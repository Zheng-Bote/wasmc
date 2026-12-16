---
feature: strict-connector-urls
status: archived
archive-after:
release: v0.4.0
---

# Tech Spec — Strict Connector Addresses

## Decision

`crates/wasmcp-sdk` gets `BaseUrl` and `shorten_error_body`. The strict parser of `omlx-connect` moves there, and the copies in the connectors are removed. No new dependency: a full URL parser would enlarge every component, and refusing unusual addresses is safer than interpreting them.

## `BaseUrl::parse(key, raw)` (AC-1)

- Trims surrounding whitespace, then refuses control characters, whitespace, `\`, `?`, `#` and `@` anywhere.
- Requires `http://` or `https://` (any case), a host, and an optional port from 0 to 65535 made of digits only. Brackets must contain a valid IPv6 address without a zone.
- `is_loopback()`: the host is `localhost` (any case) or an IP address in the loopback range. Everything else counts as remote, also `localhost.` and short forms such as `127.1`.
- `as_str()` has no trailing slashes; `origin()` is for logs and has no path.
- The error is `INVALID_CONFIG` and names only the config key, because the value may contain a password.

## Connectors (AC-2, AC-3)

- An empty address still means the default of the mode. `agy_address` may still be `host:port`; the scheme is added before the check.
- The rules for required credentials stay as they are: `cloud` mode always needs one, `local` mode needs one for remote addresses.
- `omlx-connect` still removes a trailing `/v1` from the path, with `without_path_suffix`, which never changes the host.

## Compatibility

Addresses with a user name (`http://user:password@host`) worked before and are now refused. Credentials belong in the secret keys of the connector, where the host protects them.

## Tests (AC-1 to AC-4)

Unit tests of the SDK cover the parser; end-to-end tests run all connectors against refused addresses and a large error page. One test checks that every connector README names the rule, the error code and the limit.
