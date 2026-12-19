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

/// Markdown link targets the short README.md must keep.
const REQUIRED_README_LINKS: [&str; 10] = [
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
];

/// Sections that were removed from README.md and must not come back.
const REMOVED_README_SECTIONS: [&str; 10] = [
    "## Security & Defense-In-Depth",
    "## Component Model & Single Source of Truth",
    "## Built-in & Reference Components",
    "## CLI Reference",
    "## Target Platforms",
    "## Workspace Layout",
    "## Development & Verification",
    "## Spec-Driven Development (SDD) Governance",
    "## Roadmap",
    "### Component Risk Classes",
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
    assert!(lines <= 150, "README.md has {lines} lines");
    for link in REQUIRED_README_LINKS {
        let target = format!("]({link})");
        assert!(
            readme.contains(&target),
            "README.md does not link {link} as a Markdown link target"
        );
        let file = link.split('#').next().expect("link without fragment");
        assert!(
            workspace_root().join(file).exists(),
            "README.md links {file}, which does not exist"
        );
    }
    for line in readme.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            let lower = trimmed.to_lowercase();
            for removed in REMOVED_README_SECTIONS {
                assert!(
                    lower != removed.to_lowercase(),
                    "README.md still has removed section `{trimmed}`"
                );
            }
        }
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
            let adr = read(&format!("docs/adr/{name}"));
            let status = adr
                .lines()
                .skip(1)
                .take_while(|line| *line != "---")
                .find_map(|line| line.strip_prefix("status:"))
                .map(str::trim)
                .unwrap_or_else(|| panic!("{name} has no status in its frontmatter"));
            let target = format!("]({name})");
            let row = index
                .lines()
                .find(|line| line.contains(&target))
                .unwrap_or_else(|| panic!("ADR index misses Markdown link to {name}"));
            assert!(
                row.contains(status),
                "ADR index row for {name} does not contain status `{status}`: {row}"
            );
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
    let nav_text = read("docs/docs.json");
    let nav: serde_json::Value = serde_json::from_str(&nav_text)
        .unwrap_or_else(|e| panic!("docs/docs.json is not valid JSON: {e}"));
    let groups = nav["navigation"]["groups"]
        .as_array()
        .unwrap_or_else(|| panic!("docs/docs.json has no navigation.groups array"));
    let mut listed: Vec<&str> = Vec::new();
    for group in groups {
        let pages = group["pages"]
            .as_array()
            .unwrap_or_else(|| panic!("docs/docs.json group has no pages array"));
        for page in pages {
            let page = page
                .as_str()
                .unwrap_or_else(|| panic!("docs/docs.json page entry is not a string: {page}"));
            let file = format!("docs/{page}.md");
            assert!(
                workspace_root().join(&file).exists(),
                "docs/docs.json lists {page}, but {file} does not exist"
            );
            listed.push(page);
        }
    }
    for page in [
        "explanation/security-model",
        "explanation/component-model",
        "adr/README",
        "roadmap",
    ] {
        assert!(index.contains(page), "docs/README.md misses {page}");
        assert!(listed.contains(&page), "docs/docs.json misses {page}");
    }
    assert!(
        index.contains("CONTRIBUTING.md"),
        "docs/README.md misses CONTRIBUTING.md"
    );
}
