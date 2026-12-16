---
feature: secret-handles
status: archived
archive-after:
touches:
  - wit/**
  - constitution.md
  - crates/wasmcp-runtime/**
  - crates/wasmcp-cli/**
  - crates/wasmcp-telemetry/**
  - crates/wasmcp-mcp/tests/**
  - crates/wasmcp-dispatcher/tests/**
  - components/**
  - docs/adr/0013-tool-abi-0-4-and-strict-secret-handles.md
  - docs/requirements.md
  - docs/arc42.md
  - docs/docs.json
  - docs/img/**
  - opencode.json
  - .opencode/agents/local_tier-0.md
  - README.md
  - CHANGELOG.md
release: v0.4.0
---

# Tech Spec — Secret Handles

Implements `docs/prd/secret-handles.md`, ADR 0007 decision 4 and ADR 0013. No new dependency.

## 1. WIT — AC-1, AC-3, AC-5

`wit/wasmcp-tool.wit` becomes `wasmcp:tool@0.4.0`. The current file is kept unchanged as `wit/wasmcp-tool-0.3.wit` and is frozen. Changes in `0.4.0`:

```wit
interface config {
    /// Returns `none` for keys in `[config] secret_keys`.
    get: func(key: string) -> option<string>;
    /// True if a declared key has a non-blank value. Works for secret keys.
    is-set: func(key: string) -> bool;
}

interface http {
    variant secret-format {
        /// Prefix followed by the secret, e.g. `Bearer ` or an empty prefix.
        prefixed(string),
        /// HTTP Basic with this user name and the secret as password.
        basic(string),
    }
    record secret-header {
        name: string,
        secret-key: string,
        format: secret-format,
    }
    record http-request {
        // existing fields
        secret-headers: list<secret-header>,
    }
}
```

## 2. Two ABIs in the runtime — AC-1

`bindings.rs` generates a second module for `0.3.0`. Both are added to the one `Linker`; their interface names differ by version. The ABI follows from the exported interface (`wasmcp:tool/tool@0.3.0` or `@0.4.0`) and is determined from the loaded component before each call. The exported interface also decides about secrets: a component that exports `0.4.0` but imports `config@0.3.0` cannot read them. `get-tools` and `call-tool` are each called through one function that converts the `0.3.0` types into the host types, so that limits, cancellation and error mapping exist only once. The `0.3.0` host implementations delegate to those of `0.4.0`, except for `config.get`.

## 3. Manifest — AC-2

`ConfigSpec` gets `secret_keys` (default empty), checked in `ComponentManifest::validate`. The manifest digest covers the field like every other one. `wasmcp validate` prints a hint for a manifest that declares a credential-shaped key (`_key`, `_token`, `_password`, `_secret`) outside `secret_keys`.

Agents use a separate `Linker` with only WASI and `wasmcp:agent`. An agent component that imports `wasmcp:tool/http` or a database interface is refused.

## 4. Configuration access — AC-3, AC-4

`HostState` holds the secret key names next to the scoped config. `config.get` of `0.4.0` returns `none` for them, also if the key is set. The older ABIs return the value and log the `WARN` event `security.secret_read_deprecated`. The redactor still knows all values, whichever ABI is used.

## 5. Secret headers — AC-5, AC-6

The host function looks up the key first. Order in `HostHttpClient::send`: URL, allowlist, method, ordinary headers, then secret headers, so that a header value is built only for a permitted host.

- The key must be in `secret_keys` and have a value of at least 4 characters besides surrounding whitespace. A blank value counts as not set, also for `opencode_password`. `prefixed` uses the value without surrounding whitespace, as the connectors did before. `basic` uses it unchanged; a user name with `:` is refused (RFC 7617).
- A secret header whose name the request already contains is refused. Headers that control connection or routing (`host`, `content-length`, `transfer-encoding`, `connection`, `proxy-connection`, `proxy-authorization`, `forwarded`, `x-forwarded-host` and others) are refused in every request, secret or not, for both ABIs: with `host`, a component could reach another site behind a permitted address.
- Together with secret headers, `accept-encoding` and `range` are refused, because a compressed or partial answer would hide a returned secret. A prefix has at most 64 and a user name at most 256 bytes.
- `http://` to port 443 is refused for requests with secrets, so that a component cannot drop the encryption of a host permitted for HTTPS.
- Loopback targets never use a proxy of the host environment. For other targets the proxy settings of the operator apply.
- The header value is built in a `SecretString` and marked as sensitive.
- The response passes through a redactor that holds exactly the inserted values: the secret its JSON-escaped form and, for Basic, the encoded form. A response header whose name contains a secret is dropped. Other configuration values stay readable in the response, because connectors need them.
- The encoded form needs no entry in the redactor of the invocation: the guest never receives it, so it cannot appear in logs or errors.

Redirects stay blocked, so a secret cannot leave the allowlist that way. In a dry run `send` is refused before any secret is read (ADR 0010).

## 6. Connectors — AC-7

| Connector | Secret header | Format |
| :--- | :--- | :--- |
| `agy-connect` | `x-antigravity-csrf-token`: `agy_csrf_token`; `authorization`: `agy_api_key` | empty prefix; `Bearer ` |
| `claude-connect` | `x-api-key`: `anthropic_api_key` | empty prefix |
| `ollama-connect` | `authorization`: `ollama_api_key` | `Bearer ` |
| `opencode-connect` | `authorization`: `opencode_api_key`, otherwise `opencode_password` | `Bearer `; `basic(opencode_username)` |
| `openrouter-connect` | `authorization`: `openrouter_api_key` | `Bearer ` |

The checks for missing configuration use `is-set`. The guests' own scrubbing code is removed, because the guest no longer knows the value.

## 7. Limits and documentation — AC-8

- A component can send a secret to every host on its allowlist, including the loopback ports of the connectors.
- A server that returns a transformed secret is not detected. The length of a secret can be derived from the length of an answer that contains it.
- A short or common secret is also replaced where it appears by chance, which can damage a response. Use long random values.
- With an `http://` address on another port the credential is sent unencrypted, as before.
- A key that is not in `secret_keys` is readable as before. Operators see `secret_keys` in the manifest.

## 8. Tests

The fixture `dry-run-probe` stays on `0.3.0` and proves compatibility, the fixture `test-tool` moves to `0.4.0`. A local HTTP server checks the exact headers, echoes them in headers and body, and proves that a refused request never arrives. The existing connector tests must pass with unchanged expected requests.
