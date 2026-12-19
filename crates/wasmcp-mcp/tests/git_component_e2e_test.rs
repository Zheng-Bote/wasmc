//! End-to-end tests of `components/git` against repositories made by the real `git` program.

use std::collections::BTreeSet;
use std::fs::{self, File, FileTimes};
use std::future::Future;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tempfile::TempDir;
use wasmcp_dispatcher::{
    DispatchRequest, Dispatcher, DispatcherConfig, GuardrailConfig, HostConfigFile,
};
use wasmcp_policy::ApprovalStore;
use wasmcp_runtime::{Registry, RuntimeEngine};
use wasmcp_telemetry::BufferSink;

fn block_on<F: Future>(fut: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime")
        .block_on(fut)
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn git_wasm() -> &'static Path {
    static WASM: OnceLock<PathBuf> = OnceLock::new();
    WASM.get_or_init(|| {
        let root = workspace_root();
        let target = root.join("target/wasm-components");
        let output = Command::new("cargo")
            .args(["build", "--target", "wasm32-wasip2", "--manifest-path"])
            .arg(root.join("components/git/Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .output()
            .expect("build component");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target.join("wasm32-wasip2/debug/wasmcp_git.wasm")
    })
}

/// A repository and the installed component, with the limits of the real manifest.
struct Fixture {
    dir: TempDir,
    _registry: TempDir,
    dispatcher: Dispatcher,
}

impl Fixture {
    fn new(dir: TempDir) -> Self {
        let registry_dir = TempDir::new().expect("registry dir");
        let registry = Registry::open(registry_dir.path()).expect("open registry");
        let sink = Arc::new(BufferSink::new());
        let engine = Arc::new(
            RuntimeEngine::new(Arc::clone(&sink) as Arc<dyn wasmcp_telemetry::TelemetrySink>)
                .expect("engine"),
        );
        let manifest = workspace_root().join("components/git/manifest.toml");
        block_on(registry.install(&engine, git_wasm(), &manifest)).expect("install git");
        let dispatcher = Dispatcher::new(DispatcherConfig {
            registry,
            engine,
            profile: None,
            workspace_dir: Some(dir.path().to_path_buf()),
            workspace_config: None,
            host_config: HostConfigFile::default(),
            approval_store: Arc::new(ApprovalStore::new()),
            guardrails: GuardrailConfig::default(),
            telemetry: sink,
        })
        .expect("dispatcher");
        Self {
            dir,
            _registry: registry_dir,
            dispatcher,
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Returns the output, or the error as text.
    fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        block_on(self.dispatcher.invoke(DispatchRequest {
            request_id: None,
            tool_name: tool.to_owned(),
            arguments,
            dry_run: false,
            approval_id: None,
            trace_id: None,
            parent_span_id: None,
            session_id: None,
        }))
        .map(|out| serde_json::from_str(&out.text).expect("json output"))
        .map_err(|e| format!("{e:?}"))
    }

    fn status(&self) -> BTreeSet<(String, String)> {
        let out = self.call("git_status", json!({})).expect("git_status");
        out["changed_files"]
            .as_array()
            .expect("changed_files")
            .iter()
            .map(|f| (text(&f["path"]), text(&f["status"])))
            .collect()
    }

    /// Status and log must match the answers of `git`.
    fn assert_matches_git(&self) {
        assert_eq!(self.status(), expected_status(self.path()));
        let log = self
            .call("git_log", json!({"limit": 100}))
            .expect("git_log");
        let ours: Vec<String> = log["commits"]
            .as_array()
            .expect("commits")
            .iter()
            .map(|c| text(&c["oid"]))
            .collect();
        let theirs = git(
            self.path(),
            &["log", "--first-parent", "-100", "--format=%H"],
        );
        assert_eq!(ours, theirs.lines().collect::<Vec<_>>());
        self.call("git_diff", json!({})).expect("git_diff");
    }

    fn diff_of(&self, file: &str) -> String {
        let out = self
            .call("git_diff", json!({"file": file}))
            .expect("git_diff");
        text(&out["files"][0]["diff"])
    }
}

fn text(value: &Value) -> String {
    value.as_str().expect("string").to_owned()
}

fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
        .args(["-c", "gc.auto=0", "-c", "protocol.file.allow=always"])
        .args(args);
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command(dir, args).output().expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8")
}

fn expected_status(dir: &Path) -> BTreeSet<(String, String)> {
    let diff = git(
        dir,
        &["diff", "HEAD", "--name-status", "--no-renames", "-z"],
    );
    let fields: Vec<&str> = diff.split_terminator('\0').collect();
    let mut files = BTreeSet::new();
    for pair in fields.chunks(2) {
        let status = match pair[0] {
            "A" => "added",
            "D" => "deleted",
            "M" | "T" => "modified",
            "U" => continue,
            other => panic!("unexpected status {other}"),
        };
        files.insert((pair[1].to_owned(), status.to_owned()));
    }
    let untracked = git(dir, &["ls-files", "-o", "--exclude-standard", "-z"]);
    for path in untracked.split_terminator('\0') {
        files.insert((path.to_owned(), "untracked".to_owned()));
    }
    files
}

fn write(dir: &Path, path: &str, content: impl AsRef<[u8]>) {
    let full = dir.join(path);
    fs::create_dir_all(full.parent().expect("parent")).expect("create dir");
    fs::write(full, content).expect("write file");
}

fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn init() -> TempDir {
    let dir = TempDir::new().expect("repo dir");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    dir
}

/// A repository whose file versions are similar enough for deltas.
fn repository_with_history() -> TempDir {
    let dir = init();
    for version in 0..30 {
        let mut content = String::new();
        for line in 0..400 {
            let edited = if line == version * 7 { version } else { 0 };
            content.push_str(&format!("line {line} of the file, edit {edited}\n"));
        }
        write(dir.path(), "src/history.txt", content);
        write(dir.path(), &format!("src/nested/f{version}.txt"), "x\n");
        commit(dir.path(), &format!("version {version}"));
    }
    dir
}

/// Pseudo-random bytes that cannot be compressed.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn pack_files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir.join(".git/objects/pack"))
        .expect("pack dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == extension))
        .collect();
    found.sort();
    found
}

// git-real-repositories AC-1: all tools work in a fresh clone
#[test]
fn test_fresh_clone() {
    let origin = repository_with_history();
    let dir = TempDir::new().expect("clone dir");
    let source = format!("file://{}", origin.path().display());
    git(dir.path(), &["clone", "-q", &source, "."]);
    assert_eq!(pack_files(dir.path(), "pack").len(), 1);
    let repo = Fixture::new(dir);
    repo.assert_matches_git();
    assert!(repo.status().is_empty());

    write(repo.path(), "src/history.txt", "short\n");
    repo.assert_matches_git();
    let diff = repo.diff_of("src/history.txt");
    assert!(diff.contains("-line 203 of the file, edit 29\n"), "{diff}");
    assert!(diff.contains("+short\n"));
}

// git-real-repositories AC-1: offset deltas, reference deltas, several packs and loose objects together
#[test]
fn test_deltas_and_several_packs() {
    for offsets in ["true", "false"] {
        let dir = repository_with_history();
        let setting = format!("repack.useDeltaBaseOffset={offsets}");
        git(
            dir.path(),
            &["-c", &setting, "repack", "-a", "-d", "-f", "-q"],
        );
        let index = pack_files(dir.path(), "idx").remove(0);
        let index = index.to_str().expect("utf8");
        let listing = git(dir.path(), &["verify-pack", "-v", index]);
        assert!(listing.contains("chain length"), "no deltas: {listing}");

        write(dir.path(), "second.txt", "second pack\n");
        commit(dir.path(), "second pack");
        git(dir.path(), &["repack", "-d", "-q"]);
        write(dir.path(), "third.txt", "loose\n");
        commit(dir.path(), "loose objects");
        assert_eq!(pack_files(dir.path(), "pack").len(), 2);

        // Every old version is read through its delta chain.
        for version in [0, 13, 28] {
            let name = format!("HEAD~{}:src/history.txt", 31 - version);
            let old = git(dir.path(), &["show", &name]);
            write(dir.path(), &format!("old{version}.txt"), old);
        }
        commit(dir.path(), "old versions");
        git(
            dir.path(),
            &["-c", &setting, "repack", "-a", "-d", "-f", "-q"],
        );
        for version in [0, 13, 28] {
            fs::remove_file(dir.path().join(format!("old{version}.txt"))).expect("remove");
        }
        let repo = Fixture::new(dir);
        repo.assert_matches_git();
        for version in [13, 28] {
            let line = format!("-line {} of the file, edit {version}\n", version * 7);
            assert!(repo.diff_of(&format!("old{version}.txt")).contains(&line));
        }
    }
}

// git-real-repositories AC-1: after `git gc`
#[test]
fn test_after_gc() {
    let dir = repository_with_history();
    git(dir.path(), &["gc", "-q"]);
    let repo = Fixture::new(dir);
    write(repo.path(), "src/nested/f3.txt", "changed\n");
    repo.assert_matches_git();
}

// git-real-repositories AC-1: the history of a shallow clone ends without an error
#[test]
fn test_shallow_clone() {
    let origin = repository_with_history();
    let dir = TempDir::new().expect("clone dir");
    let source = format!("file://{}", origin.path().display());
    git(dir.path(), &["clone", "-q", "--depth", "3", &source, "."]);
    Fixture::new(dir).assert_matches_git();
}

// git-real-repositories AC-2: a pack above the memory limit of 64 MB
#[test]
fn test_pack_larger_than_memory() {
    let dir = init();
    git(dir.path(), &["config", "core.compression", "0"]);
    for n in 0..10 {
        write(dir.path(), &format!("big{n}.bin"), noise(n, 8_000_000));
    }
    write(dir.path(), "small.txt", "small\n");
    commit(dir.path(), "large files");
    git(dir.path(), &["repack", "-a", "-d", "-q"]);
    let pack = pack_files(dir.path(), "pack").remove(0);
    assert!(fs::metadata(pack).expect("pack").len() > 64 * 1024 * 1024);

    let repo = Fixture::new(dir);
    write(repo.path(), "small.txt", "changed\n");
    write(repo.path(), "big3.bin", "now small\n");
    repo.assert_matches_git();
    assert!(repo.diff_of("small.txt").contains("-small\n+changed\n"));
    assert_eq!(repo.diff_of("big3.bin"), "binary or too large");
}

// git-real-repositories AC-3: unchanged tracked files and ignored files are not read
#[test]
fn test_reads_only_what_is_needed() {
    let dir = init();
    write(dir.path(), ".gitignore", "target/\n");
    write(dir.path(), "tracked.txt", "before\n");
    let old = SystemTime::now() - Duration::from_secs(3600);
    let set_time = |path: &Path| {
        let file = File::options().write(true).open(path).expect("open");
        file.set_times(FileTimes::new().set_modified(old))
            .expect("set time");
    };
    set_time(&dir.path().join("tracked.txt"));
    commit(dir.path(), "one");

    // Far above the memory limit, and a directory that cannot even be listed.
    fs::create_dir_all(dir.path().join("target/locked")).expect("dirs");
    let big = File::create(dir.path().join("target/big")).expect("big");
    big.set_len(4 * 1024 * 1024 * 1024).expect("sparse file");
    let locked = dir.path().join("target/locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("lock");

    let repo = Fixture::new(dir);
    assert!(repo.status().is_empty());

    // Same size and time: like Git, the tool trusts the index and does not look inside.
    write(repo.path(), "tracked.txt", "after!\n");
    set_time(&repo.path().join("tracked.txt"));
    assert!(repo.status().is_empty());

    // Another time: now the content counts, not the time.
    write(repo.path(), "tracked.txt", "after!\n");
    repo.assert_matches_git();
    assert_eq!(repo.status().len(), 1);
    write(repo.path(), "tracked.txt", "before\n");
    assert!(repo.status().is_empty());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).expect("unlock");
}

// git-real-repositories AC-4: ignore rules, with tracked files as the exception
#[test]
fn test_ignore_rules() {
    let dir = init();
    write(dir.path(), "build/kept.txt", "tracked although ignored\n");
    write(dir.path(), "a.txt", "a\n");
    commit(dir.path(), "one");
    write(
        dir.path(),
        ".gitignore",
        "build/\n*.log\n!keep.log\n/only-root\n**/deep/*.tmp\n",
    );
    write(dir.path(), "sub/.gitignore", "!special.log\nlocal\n");
    write(dir.path(), ".git/info/exclude", "secret.txt\n");
    for path in [
        "build/new.txt",
        "x.log",
        "keep.log",
        "only-root",
        "sub/only-root",
        "sub/special.log",
        "sub/other.log",
        "sub/local",
        "local",
        "sub/deep/a.tmp",
        "sub/deep/a.txt",
        "secret.txt",
        "name with spaces.txt",
    ] {
        write(dir.path(), path, "new\n");
    }
    write(dir.path(), "build/kept.txt", "changed\n");
    let repo = Fixture::new(dir);
    repo.assert_matches_git();
    let status = repo.status();
    assert!(status.contains(&("build/kept.txt".to_owned(), "modified".to_owned())));
    assert!(status.contains(&("sub/special.log".to_owned(), "untracked".to_owned())));
    assert!(!status.iter().any(|(path, _)| path == "secret.txt"));
}

// git-real-repositories AC-3: every kind of change, in all index versions
#[test]
fn test_kinds_of_changes() {
    for version in ["2", "4"] {
        let dir = init();
        for name in [
            "same", "edited", "gone", "unstaged", "staged", "reverted", "kind",
        ] {
            write(dir.path(), &format!("dir/{name}.txt"), format!("{name}\n"));
        }
        symlink("dir/same.txt", dir.path().join("link")).expect("link");
        symlink("dir/same.txt", dir.path().join("link-same")).expect("link");
        commit(dir.path(), "one");
        git(dir.path(), &["update-index", "--index-version", version]);

        write(dir.path(), "dir/edited.txt", "other\n");
        fs::remove_file(dir.path().join("dir/gone.txt")).expect("remove");
        git(dir.path(), &["rm", "-q", "--cached", "dir/unstaged.txt"]);
        write(dir.path(), "dir/staged.txt", "staged\nmore\n");
        write(dir.path(), "dir/reverted.txt", "changed in the index\n");
        write(dir.path(), "new-staged.txt", "new\n");
        git(
            dir.path(),
            &[
                "add",
                "dir/staged.txt",
                "dir/reverted.txt",
                "new-staged.txt",
            ],
        );
        write(dir.path(), "dir/reverted.txt", "reverted\n");
        // Needs an index with extended flags (version 3).
        write(dir.path(), "intent.txt", "later\n");
        git(dir.path(), &["add", "-N", "intent.txt"]);
        fs::remove_file(dir.path().join("link")).expect("remove");
        symlink("elsewhere", dir.path().join("link")).expect("link");
        fs::remove_file(dir.path().join("dir/kind.txt")).expect("remove");
        symlink("same.txt", dir.path().join("dir/kind.txt")).expect("link");
        write(dir.path(), "untracked.txt", "untracked\n");

        let repo = Fixture::new(dir);
        repo.assert_matches_git();
        let status = repo.status();
        for (path, kind) in [
            ("new-staged.txt", "added"),
            ("intent.txt", "added"),
            ("untracked.txt", "untracked"),
            ("dir/gone.txt", "deleted"),
            ("link", "modified"),
        ] {
            assert!(
                status.contains(&(path.to_owned(), kind.to_owned())),
                "{path}"
            );
        }
        assert!(!status.iter().any(|(path, _)| path == "dir/reverted.txt"));
        assert!(repo.diff_of("link").contains("-dir/same.txt\n+elsewhere\n"));

        // Without an index every file is compared by its content.
        fs::remove_file(repo.path().join(".git/index")).expect("remove index");
        assert!(
            repo.status()
                .contains(&("dir/edited.txt".to_owned(), "modified".to_owned()))
        );
    }
}

// git-real-repositories AC-3: folders in the place of files, and links in the place of folders
#[test]
fn test_replaced_files_and_folders() {
    let dir = init();
    write(dir.path(), "file", "file\n");
    write(dir.path(), "folder/inside.txt", "inside\n");
    write(dir.path(), "other/inside.txt", "from the other folder\n");
    commit(dir.path(), "one");
    fs::remove_file(dir.path().join("file")).expect("remove");
    write(dir.path(), "file/new.txt", "new\n");
    fs::remove_dir_all(dir.path().join("folder")).expect("remove");
    symlink("other", dir.path().join("folder")).expect("link");

    let repo = Fixture::new(dir);
    repo.assert_matches_git();
    let status = repo.status();
    assert!(status.contains(&("file/new.txt".to_owned(), "untracked".to_owned())));
    assert!(status.contains(&("folder/inside.txt".to_owned(), "deleted".to_owned())));
    assert!(repo.diff_of("file/new.txt").contains("+new\n"));
    let diff = repo.diff_of("folder/inside.txt");
    assert!(
        diff.contains("-inside\n") && !diff.contains("other"),
        "{diff}"
    );
}

// git-real-repositories AC-4: upper and lower case in ignore rules follow core.ignorecase
#[test]
fn test_ignore_case() {
    for ignore_case in ["true", "false"] {
        let dir = init();
        git(dir.path(), &["config", "core.ignorecase", ignore_case]);
        write(dir.path(), "a.txt", "a\n");
        commit(dir.path(), "one");
        write(dir.path(), ".gitignore", "*.LOG\n");
        write(dir.path(), "x.log", "x\n");
        let repo = Fixture::new(dir);
        repo.assert_matches_git();
        assert_eq!(
            repo.status().len(),
            if ignore_case == "true" { 1 } else { 2 }
        );
    }
}

// git-real-repositories AC-3: a merge conflict and a repository without commits
#[test]
fn test_conflict_and_empty_repository() {
    let dir = init();
    write(dir.path(), "a.txt", "base\n");
    let empty = Fixture::new(dir);
    assert_eq!(
        empty.status(),
        BTreeSet::from([("a.txt".to_owned(), "untracked".to_owned())])
    );

    commit(empty.path(), "base");
    git(empty.path(), &["checkout", "-q", "-b", "other"]);
    write(empty.path(), "a.txt", "other\n");
    commit(empty.path(), "other");
    git(empty.path(), &["checkout", "-q", "main"]);
    write(empty.path(), "a.txt", "main\n");
    commit(empty.path(), "main");
    let merge = git_command(empty.path(), &["merge", "-q", "other"])
        .output()
        .expect("merge");
    assert!(!merge.status.success(), "the merge must conflict");
    empty.assert_matches_git();
}

/// The call may succeed or fail, but a failure must be one of our structured errors.
fn assert_contained(repo: &Fixture, what: &str) {
    for tool in ["git_status", "git_log", "git_diff"] {
        if let Err(error) = repo.call(tool, json!({})) {
            assert!(error.contains("GIT_"), "{what}, {tool}: {error}");
        }
    }
}

// git-real-repositories AC-5: damaged packs, pack indexes and index files end in a structured error
#[test]
fn test_damaged_files() {
    let dir = repository_with_history();
    git(dir.path(), &["repack", "-a", "-d", "-f", "-q"]);
    let targets = [
        pack_files(dir.path(), "pack").remove(0),
        pack_files(dir.path(), "idx").remove(0),
        dir.path().join(".git/index"),
    ];
    for target in targets {
        let name = target
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        let original = fs::read(&target).expect("read");
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).expect("writable");
        let mut variants: Vec<Vec<u8>> = [0, 7, 12, 100, original.len() / 2, original.len() - 21]
            .iter()
            .map(|len| original[..*len].to_vec())
            .collect();
        for round in 0..8u64 {
            let mut damaged = original.clone();
            for hit in noise(round + 1, 8 * 12).as_chunks::<8>().0 {
                let hit = u64::from_le_bytes(*hit);
                let at = (hit >> 8) as usize % damaged.len();
                damaged[at] = hit as u8;
            }
            variants.push(damaged);
        }
        // Everything after the header replaced by the worst number there is.
        let mut high = original.clone();
        high[12..].fill(0xff);
        variants.push(high);
        for (n, variant) in variants.iter().enumerate() {
            fs::write(&target, variant).expect("damage");
            // A new host each time, so that the circuit breaker stays out of the way.
            let copy = TempDir::new().expect("copy dir");
            let status = Command::new("cp")
                .args(["-R", &format!("{}/.", dir.path().display())])
                .arg(copy.path())
                .status()
                .expect("cp");
            assert!(status.success());
            assert_contained(&Fixture::new(copy), &format!("{name} variant {n}"));
        }
        fs::write(&target, original).expect("restore");
    }
    Fixture::new(dir).assert_matches_git();
}

/// Writes a pack with the given raw entries, without valid checksums.
fn write_pack(dir: &Path, entries: &[([u8; 20], Vec<u8>)]) {
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    let mut offsets = Vec::new();
    for (_, raw) in entries {
        offsets.push(pack.len() as u32);
        pack.extend_from_slice(raw);
    }
    pack.extend_from_slice(&[0; 20]);
    let mut idx = b"\xfftOc\0\0\0\x02".to_vec();
    for first in 0..=255u8 {
        let count = entries.iter().filter(|(name, _)| name[0] <= first).count();
        idx.extend_from_slice(&(count as u32).to_be_bytes());
    }
    for (name, _) in entries {
        idx.extend_from_slice(name);
    }
    idx.extend(vec![0; entries.len() * 4]);
    for offset in offsets {
        idx.extend_from_slice(&offset.to_be_bytes());
    }
    idx.extend_from_slice(&[0; 40]);
    write(dir, ".git/objects/pack/pack-test.pack", pack);
    write(dir, ".git/objects/pack/pack-test.idx", idx);
}

// git-real-repositories AC-5: wrong lengths in the index, which once led to a trap
#[test]
fn test_damaged_index_extensions() {
    for (tail, reason) in [
        (b"TREE\xff\xff\xff\xeb".as_slice(), "GIT_CORRUPT"),
        (b"TREE\0\0\0\x64", "GIT_CORRUPT"),
        (b"TRE", "GIT_CORRUPT"),
        (b"sdir\0\0\0\0", "sparse index"),
        (b"abcd\0\0\0\0", "unknown index extension"),
    ] {
        let dir = init();
        let mut index = b"DIRC\0\0\0\x03\0\0\0\0".to_vec();
        index.extend_from_slice(tail);
        index.extend_from_slice(&[0; 20]);
        write(dir.path(), ".git/index", index);
        let error = Fixture::new(dir)
            .call("git_status", json!({}))
            .expect_err(reason);
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

// git-real-repositories AC-5: far too many files end in an error, not in exhausted memory
#[test]
fn test_too_many_files() {
    let dir = init();
    let blob = write_blob(dir.path());
    // Seven levels with twelve entries each, all pointing to the same next level.
    let mut entry = ("100644", blob);
    for _ in 0..7 {
        let mut tree = Vec::new();
        for n in 0..12 {
            tree.extend_from_slice(format!("{} n{:02}\0", entry.0, n).as_bytes());
            tree.extend_from_slice(&raw_oid(&entry.1));
        }
        write(dir.path(), "raw", tree);
        let oid = git(dir.path(), &["hash-object", "-t", "tree", "-w", "raw"]);
        entry = ("40000", oid.trim().to_owned());
    }
    let commit = git(dir.path(), &["commit-tree", &entry.1, "-m", "bomb"]);
    write(dir.path(), ".git/refs/heads/main", commit);
    let error = Fixture::new(dir)
        .call("git_status", json!({}))
        .expect_err("too many files");
    assert!(
        error.contains("so many") || error.contains("ResourceLimit(\"fuel"),
        "{error}"
    );
}

fn write_blob(dir: &Path) -> String {
    write(dir, "raw", "content\n");
    git(dir, &["hash-object", "-w", "raw"]).trim().to_owned()
}

fn raw_oid(hex: &str) -> Vec<u8> {
    (0..20)
        .map(|n| u8::from_str_radix(&hex[n * 2..n * 2 + 2], 16).expect("hex"))
        .collect()
}

// git-real-repositories AC-5: damaged delta instructions
#[test]
fn test_damaged_deltas() {
    // zlib data made of one stored block.
    let stored = |data: &[u8]| {
        let len = data.len() as u16;
        let mut raw = vec![0x78, 0x01, 0x01];
        raw.extend_from_slice(&len.to_le_bytes());
        raw.extend_from_slice(&(!len).to_le_bytes());
        raw.extend_from_slice(data);
        let (mut a, mut b) = (1u32, 0u32);
        for byte in data {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        raw.extend_from_slice(&((b << 16) | a).to_be_bytes());
        raw
    };
    let cases: [(&str, &[u8], &str); 7] = [
        ("wrong base size", &[9, 4, 0x90, 4], "GIT_CORRUPT"),
        ("copy behind the base", &[4, 8, 0x91, 2, 8], "GIT_CORRUPT"),
        ("reserved instruction", &[4, 4, 0], "GIT_CORRUPT"),
        ("literal behind the end", &[4, 4, 4, b'x'], "GIT_CORRUPT"),
        ("result too long", &[4, 2, 0x90, 4], "GIT_CORRUPT"),
        ("result too short", &[4, 9, 0x90, 4], "GIT_CORRUPT"),
        (
            "huge result",
            &[4, 0xff, 0xff, 0xff, 0xff, 0x7f, 0x90, 4],
            "GIT_OBJECT_TOO_LARGE",
        ),
    ];
    for (what, delta, code) in cases {
        let dir = init();
        let mut base = vec![0x14];
        base.extend(stored(b"base"));
        let mut raw = vec![0x70 | delta.len() as u8];
        raw.extend_from_slice(&[0x22; 20]);
        raw.extend(stored(delta));
        write_pack(dir.path(), &[([0x11; 20], raw), ([0x22; 20], base)]);
        write(dir.path(), ".git/refs/heads/main", "11".repeat(20));
        let error = Fixture::new(dir)
            .call("git_log", json!({}))
            .expect_err(what);
        assert!(error.contains(code), "{what}: {error}");
    }
}

// git-real-repositories AC-5: delta cycles, huge sizes and names that leave the repository
#[test]
fn test_hostile_objects() {
    let head = |dir: &Path| {
        write(
            dir,
            ".git/refs/heads/main",
            format!("{}\n", "11".repeat(20)),
        )
    };

    // Two reference deltas that need each other.
    let dir = init();
    let delta = |base: u8| {
        let mut raw = vec![0x75];
        raw.extend_from_slice(&[base; 20]);
        raw.extend_from_slice(&[0; 16]);
        raw
    };
    write_pack(
        dir.path(),
        &[([0x11; 20], delta(0x22)), ([0x22; 20], delta(0x11))],
    );
    head(dir.path());
    let error = Fixture::new(dir)
        .call("git_log", json!({}))
        .expect_err("cycle");
    assert!(error.contains("GIT_CORRUPT"), "{error}");

    // A commit that claims to be about 2^39 bytes long.
    let dir = init();
    write_pack(
        dir.path(),
        &[([0x11; 20], vec![0x9f, 0xff, 0xff, 0xff, 0xff, 0x7f, 0, 0])],
    );
    head(dir.path());
    let error = Fixture::new(dir)
        .call("git_log", json!({}))
        .expect_err("huge");
    assert!(error.contains("GIT_OBJECT_TOO_LARGE"), "{error}");

    // A tree that names a file outside the repository.
    let dir = init();
    write(dir.path(), "a.txt", "a\n");
    commit(dir.path(), "one");
    let blob = git(dir.path(), &["rev-parse", "HEAD:a.txt"]);
    let blob = blob.trim();
    let mut tree = b"100644 ..\0".to_vec();
    tree.extend(raw_oid(blob));
    write(dir.path(), "raw-tree", tree);
    let args = ["hash-object", "-t", "tree", "-w", "--literally", "raw-tree"];
    let tree = git(dir.path(), &args);
    let commit = git(dir.path(), &["commit-tree", tree.trim(), "-m", "escape"]);
    write(dir.path(), ".git/refs/heads/main", commit);
    let error = Fixture::new(dir)
        .call("git_diff", json!({}))
        .expect_err("escape");
    assert!(error.contains("GIT_CORRUPT"), "{error}");
}

// git-real-repositories AC-6: unsupported formats are named
#[test]
fn test_unsupported_formats() {
    let refuse = |dir: TempDir, reason: &str| {
        let error = Fixture::new(dir)
            .call("git_status", json!({}))
            .expect_err(reason);
        assert!(error.contains("GIT_UNSUPPORTED"), "{reason}: {error}");
        assert!(error.contains(reason), "{reason}: {error}");
    };

    let dir = TempDir::new().expect("dir");
    git(dir.path(), &["init", "-q", "--object-format=sha256"]);
    refuse(dir, "SHA-256");

    let dir = init();
    write(dir.path(), "a.txt", "a\n");
    commit(dir.path(), "one");
    git(dir.path(), &["update-index", "--split-index"]);
    refuse(dir, "split index");

    let dir = init();
    git(dir.path(), &["config", "extensions.refStorage", "reftable"]);
    refuse(dir, "reftable");

    let dir = init();
    write(dir.path(), "in/a.txt", "a\n");
    write(dir.path(), "out/deep/b.txt", "b\n");
    commit(dir.path(), "one");
    let args = ["sparse-checkout", "set", "--cone", "--sparse-index", "in"];
    git(dir.path(), &args);
    refuse(dir, "sparse index");

    let origin = repository_with_history();
    let dir = TempDir::new().expect("dir");
    let source = origin.path().to_str().expect("utf8");
    git(dir.path(), &["clone", "-q", "--shared", source, "."]);
    refuse(dir, "alternates");

    let dir = TempDir::new().expect("dir");
    let tree = dir.path().join("tree");
    let tree = tree.to_str().expect("utf8");
    git(
        origin.path(),
        &["worktree", "add", "-q", "-b", "side", tree],
    );
    let repo = Fixture::new(dir);
    let error = repo
        .call("git_status", json!({"path": "tree"}))
        .expect_err("worktree");
    assert!(
        error.contains("GIT_UNSUPPORTED") && error.contains("worktrees"),
        "{error}"
    );
}

// docs-slim-readme AC-4: guards docs/explanation/component-model.md since README.md is a landing page
// git-real-repositories AC-7: the documentation names error codes and limits
#[test]
fn test_docs_describe_supported_repositories() {
    let read = |path: &str| fs::read_to_string(workspace_root().join(path)).expect(path);
    let guide = read("components/git/README.md");
    for needed in [
        "GIT_OBJECT_NOT_FOUND",
        "GIT_OBJECT_TOO_LARGE",
        "GIT_CORRUPT",
        "GIT_UNSUPPORTED",
        "core.autocrlf",
        ".gitignore",
        "max_fuel = 2_000_000_000",
    ] {
        assert!(guide.contains(needed), "components/git/README.md: {needed}");
    }
    assert!(read("components/git/manifest.toml").contains("max_fuel = 2_000_000_000"));
    assert!(read("CHANGELOG.md").contains("git-real-repositories"));
    assert!(!read("docs/explanation/component-model.md").contains("reads only loose Git objects"));
}
