//! README.md is a short landing page, and the content it used to hold lives in the
//! documentation pages that docs/README.md and docs/docs.json list (PRD `docs-slim-readme`).

use std::collections::BTreeSet;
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
const REQUIRED_README_LINKS: [&str; 13] = [
    "docs/tutorial/getting-started.md",
    "docs/README.md#how-to-guides",
    "docs/README.md#reference",
    "docs/explanation/security-model.md",
    "docs/explanation/component-model.md",
    "docs/arc42.md",
    "docs/requirements.md",
    "docs/adr/README.md",
    "CHANGELOG.md",
    "components/README.md",
    "CONTRIBUTING.md",
    "docs/roadmap.md",
    "LICENSE",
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
            let status = format!("`{status}`");
            assert!(
                row.contains(&status),
                "ADR index row for {name} does not contain status {status}: {row}"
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
        assert!(listed.contains(&page), "docs/docs.json misses {page}");
    }
    for link in [
        "explanation/security-model.md",
        "explanation/component-model.md",
        "adr/README.md",
        "roadmap.md",
    ] {
        let target = format!("]({link})");
        assert!(
            index.contains(&target),
            "docs/README.md does not link {link} as a Markdown link target"
        );
    }
    assert!(
        index.contains("](../CONTRIBUTING.md)"),
        "docs/README.md does not link ../CONTRIBUTING.md as a Markdown link target"
    );

    let index_anchors = markdown_anchors(&index);
    for anchor in ["how-to-guides", "reference"] {
        assert!(
            index_anchors.contains(anchor),
            "docs/README.md has no heading with anchor #{anchor}"
        );
    }

    let readme_anchors = markdown_anchors(&read("README.md"));
    let mut markdown_files = Vec::new();
    collect_markdown_files(Path::new(""), &mut markdown_files);
    for file in markdown_files {
        let text = read(&file.to_string_lossy());
        for link in markdown_links(&text) {
            let Some((path, fragment)) = link.split_once('#') else {
                continue;
            };
            if path.is_empty() || fragment.is_empty() {
                continue;
            }
            let resolved = resolve_link(&file, path);
            if resolved != Path::new("README.md") {
                continue;
            }
            assert!(
                readme_anchors.contains(fragment),
                "{} links to README.md#{fragment}, which is not a heading anchor of README.md",
                file.display()
            );
        }
    }
}

/// GitHub-style heading anchors: lowercase letters, digits, spaces and hyphens, spaces to hyphens.
fn markdown_anchors(text: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('#') {
            continue;
        }
        let heading = trimmed.trim_start_matches('#');
        if !heading.starts_with(' ') && !heading.starts_with('\t') {
            continue;
        }
        let slug: String = heading
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '-')
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        anchors.insert(slug);
    }
    anchors
}

/// Collects repository Markdown files relative to the workspace root, skipping vendored/build dirs.
fn collect_markdown_files(rel: &Path, out: &mut Vec<PathBuf>) {
    let dir = workspace_root().join(rel);
    for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let child = rel.join(name.as_ref());
        let is_dir = entry.file_type().expect("file type").is_dir();
        if is_dir {
            if ["target", "node_modules", "tmp", ".git"].contains(&name.as_ref())
                || child == Path::new("docs/archive")
            {
                continue;
            }
            collect_markdown_files(&child, out);
        } else if child.extension().is_some_and(|ext| ext == "md") {
            out.push(child);
        }
    }
}

/// Extracts Markdown link targets of the form `](target)`.
fn markdown_links(text: &str) -> Vec<&str> {
    let mut links = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("](") {
        rest = &rest[start + 2..];
        if let Some(end) = rest.find(')') {
            let target = rest[..end].split_whitespace().next().unwrap_or("");
            links.push(target);
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    links
}

// manifest-strictness AC-4: docs state that component manifests refuse unknown keys and CHANGELOG marks it Breaking
#[test]
fn test_docs_state_component_manifests_refuse_unknown_keys() {
    for doc in [
        "CHANGELOG.md",
        "docs/how-to/upgrade.md",
        "docs/how-to/troubleshoot.md",
        "docs/reference/cli.md",
    ] {
        let text = read(doc);
        assert!(
            text.to_lowercase()
                .contains("component manifests refuse unknown keys"),
            "{doc} does not state that component manifests refuse unknown keys"
        );
    }
    let requirements = read("docs/requirements.md");
    let manifest_section = requirements
        .split_once("## 9.1 Component Manifest")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap_or(rest))
        .expect("docs/requirements.md has a §9.1 section");
    assert!(
        manifest_section
            .to_lowercase()
            .contains("refuses unknown keys"),
        "docs/requirements.md §9.1 does not state that component manifests refuse unknown keys"
    );
    // The entry moves from [Unreleased] to a release section, so look for the section that holds it.
    let changelog = read("CHANGELOG.md");
    let section = changelog
        .split("\n## [")
        .find(|section| {
            section
                .to_lowercase()
                .contains("component manifests refuse unknown keys")
        })
        .expect("CHANGELOG.md has a section stating that component manifests refuse unknown keys");
    assert!(
        section.contains("Breaking"),
        "the CHANGELOG.md section about strict component manifests is not marked Breaking"
    );
}

/// Resolves a relative Markdown link target from the file that contains it.
fn resolve_link(file: &Path, target: &str) -> PathBuf {
    let mut resolved = file.parent().map(Path::to_path_buf).unwrap_or_default();
    for part in Path::new(target).components() {
        match part {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            other => resolved.push(other.as_os_str()),
        }
    }
    resolved
}
