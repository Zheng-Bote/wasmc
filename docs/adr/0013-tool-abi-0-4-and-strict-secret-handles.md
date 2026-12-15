---
status: accepted
date: 2026-12-15
supersedes: []
references:
  - constitution.md
  - docs/adr/0007-encrypted-host-secret-store-and-secret-handles.md
---

# ADR 0013 — Tool ABI 0.4.0 Next to 0.3.0 and Strict Secret Handles

## Context

ADR 0007 decision 4 introduces secret handles with `wasmcp:tool@0.4.0`. Four points are open or do not hold in practice:

1. **Installed components.** For `0.x` versions, Wasmtime treats `0.3.0` and `0.4.0` as incompatible. A host that links only `0.4.0` can no longer run any installed component.
2. **Transition.** ADR 0007 lets `config.get` return secret values until v1.0. A component could then ignore the handle and read the value, so the handle would protect nothing before v1.0.
3. **Header form.** `{ name, secret-key, prefix }` covers `Bearer` and plain keys, but not HTTP Basic, which `opencode-connect` uses: there the secret is Base64-encoded together with the user name.
4. **Echoed secrets.** A server on the allowlist can return the request headers in its response. The guest would then see the value after all.

## Decision

1. **Both ABIs.** The host runs components of `wasmcp:tool@0.3.0` and `@0.4.0`. `0.3.0` is frozen and is removed in v1.0 at the earliest. The ABI is detected from the exported interface, not from the manifest.
2. **Strict from the start.** For a `0.4.0` component, `config.get` returns `none` for a key in `secret_keys`. `0.4.0` is new, so no existing component depends on the old behaviour. The transition of ADR 0007 (value plus deprecation `WARN`) applies only to `wasmcp:tool@0.3.0` and `wasmcp:agent@0.2.0`. This replaces that one sentence of ADR 0007 for `0.4.0`.
3. **Two header forms.** A secret header is either `prefixed(prefix)`, i.e. prefix plus value, or `basic(username)`, for which the host does the encoding.
4. **Presence without value.** `config.is-set(key)` tells a component whether a key has a value, so that it can still report missing configuration.
5. **Redacted responses.** The host replaces every secret it inserted, including its Basic form, in response headers and body before the guest receives them.

## Consequences

- **Positive:** With v0.4 the built-in connectors never hold an API key in guest memory. Installed components keep running without a reinstall.
- **Negative / Trade-offs:** Two sets of bindings until v1.0. A component can still send a secret to every host on its allowlist; binding a key to one host is a later extension. A server that returns a transformed secret (for example reversed) is not detected.
- **Constitutional Impact:** Security §6 says that secrets are injected "exclusively through the scoped `wasmcp:config` WIT import". Secret handles do not use that import. The sentence becomes: "Secrets and host configuration come exclusively from host-managed config (`0600` permissions). They reach a component only through the scoped `wasmcp:config` WIT import, or are inserted by the host into its own capabilities without the component seeing them, and are never exposed to LLM prompts, tool arguments, or tool schemas."
