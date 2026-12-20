//! Version, changelog, README, architecture documentation and component lockfiles name the
//! same release (PRDs `release-v0-4-0`, `release-v0-5-0`, `release-v0-6-0`, `release-v0-7-0` and
//! `release-v0-8-0`).

use std::fs;
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// release-v0-8-0 AC-1: see release-v0-7-0 AC-1
// release-v0-7-0 AC-1: see release-v0-6-0 AC-1
// release-v0-6-0 AC-1: see release-v0-4-0 AC-1
// release-v0-5-0 AC-2: see release-v0-4-0 AC-1
// release-v0-4-0 AC-1: CHANGELOG.md has a dated section for the workspace version
#[test]
fn test_changelog_has_dated_section_for_version() {
    let changelog = fs::read_to_string(workspace_root().join("CHANGELOG.md")).expect("changelog");
    let prefix = format!("## [{VERSION}] - ");
    let date = changelog
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("CHANGELOG.md has no section `{prefix}<date>`"));
    let parts: Vec<&str> = date.trim().split('-').collect();
    assert!(
        parts.iter().map(|p| p.len()).eq([4, 2, 2])
            && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())),
        "CHANGELOG.md section {VERSION} has no YYYY-MM-DD date: {date}"
    );
}

// release-v0-8-0 AC-1: see release-v0-7-0 AC-1
// release-v0-7-0 AC-1: see release-v0-6-0 AC-1
// release-v0-6-0 AC-1: see release-v0-4-0 AC-2
// release-v0-5-0 AC-2: see release-v0-4-0 AC-2
// release-v0-4-0 AC-2: the release field of arc42 names the workspace version
#[test]
fn test_arc42_release_matches_version() {
    let arc42 = fs::read_to_string(workspace_root().join("docs/arc42.md")).expect("arc42");
    let release = arc42
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .expect("docs/arc42.md has a release field");
    assert_eq!(release.trim(), format!("v{VERSION}"));
}

// release-v0-8-0 AC-1: see release-v0-7-0 AC-1
// release-v0-7-0 AC-1: see release-v0-6-0 AC-1
// release-v0-6-0 AC-1: see release-v0-5-0 AC-1
// release-v0-5-0 AC-1: the release status of the README names the workspace version
#[test]
fn test_readme_release_status_matches_version() {
    let readme = fs::read_to_string(workspace_root().join("README.md")).expect("readme");
    let status = readme
        .lines()
        .find(|line| line.starts_with("> **Release status:**"))
        .expect("README.md has a release status");
    assert!(
        status.contains(&format!("**Ready now: `v{VERSION}`**")),
        "README.md release status does not name v{VERSION}: {status}"
    );
}

// release-v0-8-0 AC-1: see release-v0-7-0 AC-1
// release-v0-7-0 AC-1: see release-v0-6-0 AC-1
// release-v0-6-0 AC-1: see release-v0-4-0 AC-3
// release-v0-5-0 AC-2: see release-v0-4-0 AC-3
// release-v0-4-0 AC-3: component lockfiles pin the SDK crates to the workspace version
#[test]
fn test_component_lockfiles_match_version() {
    let mut checked = 0;
    for entry in fs::read_dir(workspace_root().join("components")).expect("components") {
        let path = entry.expect("entry").path().join("Cargo.lock");
        let Ok(lock) = fs::read_to_string(&path) else {
            continue;
        };
        for name in ["wasmcp-sdk", "wasmcp-sdk-macros"] {
            let key = format!("name = \"{name}\"\nversion = \"");
            let Some((_, rest)) = lock.split_once(&key) else {
                continue;
            };
            let version = rest.split('"').next().unwrap_or_default();
            assert_eq!(version, VERSION, "{name} in {}", path.display());
            checked += 1;
        }
    }
    assert!(
        checked > 0,
        "no component lockfile contains the wasmcp SDK crates"
    );
}

// release-v0-7-0 AC-2: the 0.7.0 changelog section names the breaking config change
#[test]
fn test_changelog_0_7_0_names_breaking_config_change() {
    let changelog = fs::read_to_string(workspace_root().join("CHANGELOG.md")).expect("changelog");
    let mut lines = changelog
        .lines()
        .skip_while(|line| !line.starts_with("## [0.7.0]"));
    assert!(
        lines.next().is_some(),
        "CHANGELOG.md has no section starting with `## [0.7.0]`"
    );
    let section: String = lines
        .take_while(|line| !line.starts_with("## ["))
        .collect::<Vec<_>>()
        .join("\n");
    for expected in ["Breaking", "unknown keys are refused", "trusted_keys.toml"] {
        assert!(
            section.contains(expected),
            "CHANGELOG.md section [0.7.0] does not contain `{expected}`"
        );
    }
}

// release-v0-8-0 AC-2: the 0.8.0 changelog section names the breaking manifest change
#[test]
fn test_changelog_0_8_0_names_breaking_manifest_change() {
    let changelog = fs::read_to_string(workspace_root().join("CHANGELOG.md")).expect("changelog");
    let mut lines = changelog
        .lines()
        .skip_while(|line| !line.starts_with("## [0.8.0]"));
    assert!(
        lines.next().is_some(),
        "CHANGELOG.md has no section starting with `## [0.8.0]`"
    );
    let section: String = lines
        .take_while(|line| !line.starts_with("## ["))
        .collect::<Vec<_>>()
        .join("\n");
    let lower = section.to_lowercase();
    for expected in [
        "breaking",
        "component manifests refuse unknown keys",
        "wasmcp doctor",
    ] {
        assert!(
            lower.contains(expected),
            "CHANGELOG.md section [0.8.0] does not contain `{expected}`"
        );
    }
}

// release-v0-8-0 AC-3: see release-v0-7-0 AC-3
// release-v0-7-0 AC-3: see release-v0-6-0 AC-3
// release-v0-6-0 AC-3: see release-v0-4-0 AC-4
// release-v0-5-0 AC-3: see release-v0-4-0 AC-4
// release-v0-4-0 AC-4: archived specs are marked archived and name their release
#[test]
fn test_archived_specs_name_their_release() {
    let mut checked = 0;
    for kind in ["prd", "design", "plans"] {
        let dir = workspace_root().join("docs/archive").join(kind);
        for entry in fs::read_dir(&dir).expect("archive directory") {
            let path = entry.expect("entry").path();
            if path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            let text = fs::read_to_string(&path).expect("archived spec");
            let frontmatter = text.split("---").nth(1).unwrap_or_default();
            let has = |wanted: &str| frontmatter.lines().any(|line| line.starts_with(wanted));
            assert!(
                has("status: archived") && has("release: v"),
                "{} is not marked archived with a release",
                path.display()
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "docs/archive contains no specs");
}
