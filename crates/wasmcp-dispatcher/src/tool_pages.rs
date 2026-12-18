//! Reads `tools/list` of another server page by page, within limits (ADR 0018).

use std::collections::HashSet;
use std::fmt;

use serde_json::Value;
use wasmcp_policy::HostLimits;

/// How much tool list one other server may send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolListLimits {
    /// Pages of `tools/list` (`limits.max_tool_list_pages`).
    pub max_pages: usize,
    /// Tool entries in all pages together (`limits.max_tools_per_server`).
    pub max_tools: usize,
    /// Compact JSON bytes of all pages together (`limits.max_frame_bytes`).
    pub max_bytes: usize,
}

impl From<&HostLimits> for ToolListLimits {
    fn from(limits: &HostLimits) -> Self {
        Self {
            max_pages: limits.max_tool_list_pages,
            max_tools: limits.max_tools_per_server,
            max_bytes: limits.max_frame_bytes,
        }
    }
}

impl Default for ToolListLimits {
    fn default() -> Self {
        Self::from(&HostLimits::default())
    }
}

/// Why reading the tool list ended before its last page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    /// An error response, no `result.tools` array, or a `nextCursor` that is no string.
    Protocol(String),
    /// The server sent a cursor a second time, on page `page`.
    RepeatedCursor { page: usize },
    /// The list exceeds `limits.<key>`, whose value is `limit`.
    Limit { key: &'static str, limit: usize },
}

impl PageError {
    /// The key and value of the limit that was exceeded, if this is a limit error.
    #[must_use]
    pub fn limit(&self) -> Option<(&'static str, usize)> {
        match self {
            Self::Limit { key, limit } => Some((key, *limit)),
            Self::Protocol(_) | Self::RepeatedCursor { .. } => None,
        }
    }
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(reason) => f.write_str(reason),
            Self::RepeatedCursor { page } => {
                write!(f, "the cursor of page {page} was sent before")
            }
            Self::Limit { key, limit } => {
                write!(f, "the tool list exceeds limits.{key} ({limit})")
            }
        }
    }
}

/// Collects the tool entries of all pages.
#[derive(Debug)]
pub struct ToolPages {
    limits: ToolListLimits,
    pages: usize,
    bytes: usize,
    tools: Vec<Value>,
    seen: HashSet<String>,
}

impl ToolPages {
    #[must_use]
    pub fn new(limits: ToolListLimits) -> Self {
        Self {
            limits,
            pages: 0,
            bytes: 0,
            tools: Vec::new(),
            seen: HashSet::new(),
        }
    }

    /// Takes one `tools/list` response and returns the cursor for the next page, unchanged, or
    /// `None` after the last page. A next page beyond `max_pages` is an error before it is
    /// requested.
    ///
    /// # Errors
    /// [`PageError`] if the response is no valid page or a limit is exceeded.
    pub fn add(&mut self, response: Value) -> Result<Option<String>, PageError> {
        self.pages += 1;
        if self.pages > self.limits.max_pages {
            return Err(PageError::Limit {
                key: "max_tool_list_pages",
                limit: self.limits.max_pages,
            });
        }
        if let Some(err) = response.get("error") {
            return Err(PageError::Protocol(format!("tools/list error: {err}")));
        }
        self.bytes = self
            .bytes
            .saturating_add(serde_json::to_string(&response).map_or(usize::MAX, |s| s.len()));
        if self.bytes > self.limits.max_bytes {
            return Err(PageError::Limit {
                key: "max_frame_bytes",
                limit: self.limits.max_bytes,
            });
        }
        let Value::Object(mut response) = response else {
            return Err(PageError::Protocol(
                "tools/list response is no JSON object".to_owned(),
            ));
        };
        let Some(Value::Object(mut result)) = response.remove("result") else {
            return Err(PageError::Protocol(
                "tools/list missing `result.tools` array".to_owned(),
            ));
        };
        let Some(Value::Array(tools)) = result.remove("tools") else {
            return Err(PageError::Protocol(
                "tools/list missing `result.tools` array".to_owned(),
            ));
        };
        if self.tools.len().saturating_add(tools.len()) > self.limits.max_tools {
            return Err(PageError::Limit {
                key: "max_tools_per_server",
                limit: self.limits.max_tools,
            });
        }
        let next = match result.remove("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(cursor)) => {
                if !self.seen.insert(cursor.clone()) {
                    return Err(PageError::RepeatedCursor { page: self.pages });
                }
                Some(cursor)
            }
            Some(_) => {
                return Err(PageError::Protocol(
                    "tools/list `nextCursor` must be a string".to_owned(),
                ));
            }
        };
        if next.is_some() && self.pages >= self.limits.max_pages {
            return Err(PageError::Limit {
                key: "max_tool_list_pages",
                limit: self.limits.max_pages,
            });
        }
        self.tools.extend(tools);
        Ok(next)
    }

    /// The tool entries of all pages, in the order of the pages.
    #[must_use]
    pub fn into_tools(self) -> Vec<Value> {
        self.tools
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(names: &[&str], next: Option<Value>) -> Value {
        let tools: Vec<Value> = names.iter().map(|n| json!({ "name": n })).collect();
        let mut result = json!({ "tools": tools });
        if let Some(next) = next {
            result["nextCursor"] = next;
        }
        json!({ "jsonrpc": "2.0", "id": 1, "result": result })
    }

    fn limits(max_pages: usize, max_tools: usize, max_bytes: usize) -> ToolListLimits {
        ToolListLimits {
            max_pages,
            max_tools,
            max_bytes,
        }
    }

    fn names(pages: ToolPages) -> Vec<String> {
        pages
            .into_tools()
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect()
    }

    // tools-list-pagination AC-1: the entries of all pages are collected in order
    // tools-list-pagination AC-2: the cursor comes back unchanged, "" included; only a missing or null nextCursor ends the list
    #[test]
    fn all_pages_in_order_with_unchanged_cursors() {
        let mut pages = ToolPages::new(ToolListLimits::default());
        assert_eq!(
            pages.add(page(&["a"], Some(json!("")))),
            Ok(Some(String::new()))
        );
        assert_eq!(
            pages.add(page(&["b"], Some(json!(" x/=+ ")))),
            Ok(Some(" x/=+ ".to_owned()))
        );
        assert_eq!(pages.add(page(&["c"], Some(Value::Null))), Ok(None));
        assert_eq!(names(pages), ["a", "b", "c"]);
    }

    // tools-list-pagination AC-2: a nextCursor that is no string, an error response or a missing tools array is refused
    #[test]
    fn invalid_pages_are_refused() {
        for bad in [
            page(&["a"], Some(json!(7))),
            json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -1, "message": "no" } }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": {} }),
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": {} } }),
        ] {
            let mut pages = ToolPages::new(ToolListLimits::default());
            assert!(
                matches!(pages.add(bad.clone()), Err(PageError::Protocol(_))),
                "{bad}"
            );
        }
    }

    // tools-list-pagination AC-3: a cursor that repeats ends the reading
    #[test]
    fn a_repeated_cursor_ends_the_reading() {
        let mut pages = ToolPages::new(ToolListLimits::default());
        assert!(pages.add(page(&["a"], Some(json!("x")))).is_ok());
        assert!(pages.add(page(&["b"], Some(json!("y")))).is_ok());
        assert_eq!(
            pages.add(page(&["c"], Some(json!("x")))),
            Err(PageError::RepeatedCursor { page: 3 })
        );
    }

    // tools-list-pagination AC-3: max_tool_list_pages pages are read, and a further page is refused before it is requested
    #[test]
    fn the_page_limit_holds() {
        let mut pages = ToolPages::new(limits(2, 100, 1 << 20));
        assert!(pages.add(page(&["a"], Some(json!("1")))).is_ok());
        assert_eq!(pages.add(page(&["b"], None)), Ok(None));

        let mut pages = ToolPages::new(limits(2, 100, 1 << 20));
        assert!(pages.add(page(&["a"], Some(json!("1")))).is_ok());
        let err = pages
            .add(page(&["b"], Some(json!("2"))))
            .expect_err("limit");
        assert_eq!(
            err,
            PageError::Limit {
                key: "max_tool_list_pages",
                limit: 2
            }
        );
        assert!(err.to_string().contains("limits.max_tool_list_pages (2)"));
    }

    // tools-list-pagination AC-3: no page is accepted beyond max_tool_list_pages, also with a limit of zero
    #[test]
    fn no_page_beyond_the_limit() {
        let mut pages = ToolPages::new(limits(0, 100, 1 << 20));
        assert_eq!(
            pages.add(page(&["a"], None)),
            Err(PageError::Limit {
                key: "max_tool_list_pages",
                limit: 0
            })
        );
    }

    // tools-list-pagination AC-3: max_tools_per_server counts every entry of all pages
    #[test]
    fn the_tool_limit_holds() {
        let mut pages = ToolPages::new(limits(10, 3, 1 << 20));
        assert!(pages.add(page(&["a", "b"], Some(json!("1")))).is_ok());
        assert_eq!(pages.add(page(&["c"], None)), Ok(None));

        let mut pages = ToolPages::new(limits(10, 3, 1 << 20));
        assert!(pages.add(page(&["a", "b"], Some(json!("1")))).is_ok());
        assert_eq!(
            pages.add(page(&["c", "d"], None)),
            Err(PageError::Limit {
                key: "max_tools_per_server",
                limit: 3
            })
        );
    }

    // tools-list-pagination AC-3: all pages together count against max_frame_bytes
    #[test]
    fn the_byte_limit_counts_all_pages() {
        let first = page(&["a"], Some(json!("1")));
        let second = page(&["b"], None);
        let total = first.to_string().len() + second.to_string().len();

        let mut pages = ToolPages::new(limits(10, 100, total));
        assert!(pages.add(first.clone()).is_ok());
        assert_eq!(pages.add(second.clone()), Ok(None));

        let mut pages = ToolPages::new(limits(10, 100, total - 1));
        assert!(pages.add(first).is_ok());
        assert_eq!(
            pages.add(second),
            Err(PageError::Limit {
                key: "max_frame_bytes",
                limit: total - 1
            })
        );
    }
}
