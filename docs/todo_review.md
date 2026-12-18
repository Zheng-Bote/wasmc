# 3-Stufen-Review-Pipeline & Security-Gates

> **Grundprinzip:** *Determinismus vor LLM.*
> Ein LLM sucht keine Fehler, die ein statischer Scanner schneller, zuverlässiger und für **0 Tokens** findet (Formatierung, Linter, CVEs, Lizenzen, Secrets, Misconfigs). LLMs bewerten Semantik, Risiko, Architektur und Doku-Konsistenz.

---

## Überblick der 3 Stufen

| Stufe | Akteur | Kosten | Verantwortung |
| :--- | :--- | :--- | :--- |
| **Stufe 1: Deterministisches Gate** | `~/.local/bin/dev-gate` (+ CI) | 0 € / 0 Tokens | Sprach-Linter, Tests, `cargo audit`/`deny`, `cppcheck`, `go vet`, `osv-scanner`, `trivy` (Vulns, Secrets, Misconfigs), optional CycloneDX/SPDX-SBOM |
| **Stufe 2: Ausführung & Vorprüfung** | **OpenCode** (`Ollama` / `DeepSeek v4 Flash`) | 0 € – Cent | Führt `dev-gate --pr` aus, fixt triviale Gate-Fehler (Format, simple Lints), schreibt kompakten Gate-Summary in die PR-Beschreibung |
| **Stufe 3: Semantisches Review & Doku** | **Agy** (`Gemini 4 Neon`) → bei Architektur-Bedarf **Claude** | Mittel | Prüft Diff + Gate-Report auf Logik, Edge-Cases, Concurrency, Trust-Boundaries, CVE-Erreichbarkeit, Spec/ADR-Drift und zieht Doku (`arc42`, `README`, `CHANGELOG`) nach |

---

## Stufe 1: Deterministisches Gate (`~/.local/bin/dev-gate`)

Ein einziges, sprachübergreifendes Skript erkennt anhand der Repo-Dateien automatisch die eingesetzten Sprachen und führt die passenden Checks aus:

### Sprachspezifische Checks
* **Rust (`Cargo.toml`):**
  * `cargo fmt --all -- --check`
  * `cargo clippy --workspace --all-targets -- -D warnings`
  * `cargo test --workspace`
  * `cargo audit` *(falls installiert)*
  * `cargo deny check` *(falls installiert & `deny.toml` vorhanden)*
* **C++ (`CMakeLists.txt`):**
  * `cppcheck --enable=warning,performance,portability --error-exitcode=1` *(auf `src/`/`include/`)*
  * `ctest --test-dir build --output-on-failure` *(falls Build-Verzeichnis konfiguriert)*
  * optional `clang-tidy` *(falls installiert + `compile_commands.json` vorhanden)*
* **Go (`go.mod`):**
  * `gofmt -l .` *(darf keine unformatierten Dateien liefern)*
  * `go vet ./...`
  * `go test ./...`
  * optional `govulncheck ./...` / `golangci-lint run` *(falls installiert)*
* **TypeScript / Node (`package.json`):**
  * erkennt Root- und Sub-Pakete (z. B. `components/ref-ts/package.json`)
  * `npm run lint` / `npm test` *(sofern im `package.json` definiert und `node_modules` vorhanden)*
* **SDD (`sdd.config.yaml`):**
  * `sdd lint` / `sdd gate pre-merge` *(sofern `sdd` installiert)*

### Sprachübergreifende Security- & SBOM-Checks
* **Immer (`--pr` / Default):**
  * `osv-scanner scan source -r --allow-no-lockfiles .` — schneller Lockfile-Scan (`Cargo.lock`, `package-lock.json`, `go.sum`, `conan.lock`, …)
  * `trivy fs --scanners vuln,secret,misconfig --severity HIGH,CRITICAL --exit-code 1 .` — prüft CVEs, geleakte Secrets und Misconfigs (Dockerfiles, GitHub Actions, YAML)
* **SBOM-Modus (`--sbom`, für Releases oder explizite Security-Audits):**
  * `trivy fs --format cyclonedx --output <out>/sbom.cdx.json .` *(Security/VEX-Tooling)*
  * `trivy fs --format spdx-json --output <out>/sbom.spdx.json .` *(Lizenz-/Compliance-Nachweis)*
  * Gegenprüfung: `trivy sbom --severity HIGH,CRITICAL --exit-code 1 <out>/sbom.cdx.json` + `osv-scanner scan source -L <out>/sbom.cdx.json`
  * **Ausgabe-Ordner:** `target/sbom/` (oder `.sbom/` — **gitignored**, niemals in die Git-History committen!).

---

## Stufe 2: OpenCode (`instructions` + `permissions`)

Da OpenCode die Gates vor jedem Push/PR ausführt, liegt die Arbeitsanweisung direkt bei OpenCode:
* **Regeldatei:** `~/.config/opencode/instructions/review-gates.md` (eingebunden über `"instructions"` in `~/.config/opencode/opencode.json`).
* **Berechtigung:** In `~/.config/opencode/opencode.json` über `permissions` freigegeben: `{ "action": "shell", "resource": "dev-gate *", "effect": "allow" }` (und `{ "action": "shell", "resource": "dev-gate", "effect": "allow" }`).
* **Aufgabe von OpenCode:**
  1. Vor Push/PR `dev-gate --pr` ausführen.
  2. Offensichtliche Gate-Fehler (Formatierung, simple Lints/Warnings) direkt beheben und Gate erneut laufen lassen.
  3. Kompakte Zusammenfassung (Status je Check + etwaige offene Security-Findings) in den Abschnitt *Verification* der PR-Beschreibung schreiben.
  4. Keine Security-Checks eigenmächtig stummschalten (`.trivyignore`, `deny.toml`-Ausnahmen oder `#[allow(...)]` nur nach Freigabe / Review).

---

## Stufe 3: Semantisches Review (Agy) & Architektur-Eskalation (Claude)

Agy (`Gemini 4 Neon`) erhält den PR-Branch + den Gate-Report und prüft gezielt:
1. **Korrektheit & Edge-Cases:** Logikfehler, Ownership/Concurrency, Fehlerpfade, ungetestete Akzeptanzkriterien (`AC-<n>`).
2. **Semantische Security:** Trust-Boundaries, *Deny-by-Default*, Path-Traversal, SSRF, Command-/Prompt-Injection, Secret-Handling in Logs/Tests.
3. **Scanner-Triage:** Erreichbarkeit gemeldeter CVEs, False-Positive-Bewertung, Lizenzkonflikte, Prüfung neuer Ausnahmen (`.trivyignore` / `deny.toml`).
4. **Spec-, ADR- & Doku-Konsistenz:** Abgleich gegen `constitution.md`, ADRs, PRDs/Designs und direktes Nachziehen von `docs/arc42.md`, `README.md`, `CHANGELOG.md`.
5. **Eskalation:** Bei echten Architektur- oder tiefgreifenden Security-Design-Findings entscheidet **Claude** (bzw. der Mensch bei Governance/Merges).

---

## SBOM-Policy (PR vs. Release)

* **PRs:** Keine SBOM ins Repo committen. Schnelle FS-/Lockfile-Scans via `dev-gate --pr` (lokal + CI).
* **Releases / Tags:** `dev-gate --sbom` (bzw. CI Release-Workflow) erzeugt `sbom.cdx.json` (CycloneDX) und `sbom.spdx.json` (SPDX), scannt beide und hängt sie als **GitHub Release Assets** an.

---

## Offene TODOs für `wasmc` (und weitere Projekte)

- [x] `~/.local/bin/dev-gate` erstellen und lokal testen (Rust + C++ + Go + TS + `trivy` + `osv-scanner` + `--sbom`)
- [x] OpenCode-`instructions` (`~/.config/opencode/instructions/review-gates.md`) + `permissions` in `~/.config/opencode/opencode.json` hinterlegen
- [x] Delegation-Verweis auf `dev-gate --pr` in `~/.claude/CLAUDE.md` angleichen
- [x] `deny.toml` im `wasmc`-Repo anlegen (Lizenzen, Advisories, Bans, Sources) — `deny.toml`
- [x] Security-Job (`cargo audit`, `cargo deny`, `osv-scanner`, `trivy fs`) in `.github/workflows/ci.yml` ergänzen — umgesetzt in `.github/workflows/security.yml`
- [x] Release-Workflow um automatische CycloneDX- & SPDX-SBOM-Erzeugung als Release Assets erweitern — `.github/workflows/release-sbom.yml`
- [ ] Optional für Go-Projekte installieren: `go install golang.org/x/vuln/cmd/govulncheck@latest` und `brew install golangci-lint`
- [x] Optional in `.gitignore` prüfen, dass `.sbom/` / `target/sbom/` ignoriert sind — `.gitignore` (`/target/`, `.sbom/`)
