//! README.md is a short landing page, and the content it used to hold lives in the
//! documentation pages that docs/README.md and docs/docs.json list (PRD `docs-slim-readme`).

use std::fs;
use std::path::{Path, PathBuf};

/// Pages that took over the content of the former long README.md.
const MOVED_PAGES: [&str; 5] = [
    "docs/explanation/security-model.md",
    "docs/explanation/component-model.md",
    "CONTRIBUTING.md",
    "docs/adr/README.md",
    "docs/roadmap.md",
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    fs::read_to_string(workspace_root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

// docs-slim-readme AC-1: README.md is a landing page of at most about 150 lines with a documentation table
#[test]
fn test_readme_is_a_short_landing_page() {
    let readme = read("README.md");
    let lines = readme.lines().count();
    assert!(lines <= 160, "README.md has {lines} lines");
    for link in [
        "docs/tutorial/getting-started.md",
        "docs/README.md#how-to-guides",
        "docs/README.md#reference",
        "docs/explanation/security-model.md",
        "docs/explanation/component-model.md",
        "docs/arc42.md",
        "docs/adr/README.md",
        "CHANGELOG.md",
        "CONTRIBUTING.md",
        "docs/roadmap.md",
    ] {
        assert!(readme.contains(link), "README.md does not link {link}");
    }
    for moved in [
        "## CLI Reference",
        "## Workspace Layout",
        "## Development & Verification",
        "### Component Risk Classes",
    ] {
        assert!(!readme.contains(moved), "README.md still has {moved}");
    }
}

// docs-slim-readme AC-2: the moved content has a home, and every ADR file is in the ADR index
#[test]
fn test_moved_content_has_a_home() {
    for page in MOVED_PAGES {
        assert!(
            read(page).lines().count() > 10,
            "{page} is missing or nearly empty"
        );
    }
    let index = read("docs/adr/README.md");
    let adr_dir = workspace_root().join("docs/adr");
    for entry in fs::read_dir(&adr_dir).expect("docs/adr") {
        let name = entry.expect("adr entry").file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".md") && name != "README.md" {
            assert!(index.contains(name.as_ref()), "ADR index misses {name}");
        }
    }
    let contributing = read("CONTRIBUTING.md");
    for dir in ["reference/", "tutorial/", "how-to/", "explanation/"] {
        assert!(contributing.contains(dir), "workspace layout misses {dir}");
    }
}

// docs-slim-readme AC-3: docs/README.md and docs/docs.json list the new pages
#[test]
fn test_docs_index_lists_new_pages() {
    let index = read("docs/README.md");
    let nav = read("docs/docs.json");
    for page in [
        "explanation/security-model",
        "explanation/component-model",
        "adr/README",
        "roadmap",
    ] {
        assert!(index.contains(page), "docs/README.md misses {page}");
        assert!(nav.contains(page), "docs/docs.json misses {page}");
    }
    assert!(
        index.contains("CONTRIBUTING.md"),
        "docs/README.md misses CONTRIBUTING.md"
    );
}
