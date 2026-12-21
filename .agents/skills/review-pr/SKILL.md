---
name: review-pr
description: Review a pull request or diff for regressions, end-user PC security, architecture and convention violations, and performance. Supports a two-role team workflow (scout and lead) or a single agent running both passes sequentially, outputting a ranked Low-to-Critical report with an upfront APPROVE or REQUIRE CHANGES verdict.
---

# PR Review (`scout` → `lead`)

Review changes across four lenses—**regressions**, **security (end-user PC safety)**, **architecture & conventions**, and **performance**—combining a fast signal pass (**A**) with a pragmatic deep audit (**B**) triggered by findings or sensitive surfaces.

## Roles & Modes

- **`scout`** — Fast, full-diff signal pass (A). Sweeps every changed file, maps the blast radius, lists concrete candidate findings, and flags escalation triggers. **Never issues the final verdict.**
- **`lead`** — Verification, pragmatic deep audit (B), and final verdict. Reads `scout`'s triage packet, verifies or rejects every candidate against real code, runs the deep audit on escalated areas (plus one blind-spot check), ranks confirmed findings `Critical` → `Low`, and emits the final review.
- **`full`** *(default when working alone)* — Run `scout` first, then `lead` using that triage packet.

Use the role named by the caller (e.g., `scout` or `lead`). If no role is specified and no teammate exists, run `full`.

## Source of Truth

1. Read `wiki-llm/index.md` and `wiki-llm/conventions.md`.
2. Open only the additional `wiki-llm/` pages relevant to touched areas (e.g., `architecture.md`, `store.md`, `local.md`, `ui.md`, or the matching `*-protocol.md`).
3. Inspect the PR diff and surrounding callers/tests before asserting a finding. Do not rely on memory or guess unseen code.

## Escalation Triggers (`scout` → `lead` Deep Audit)

`lead` escalates from fast verification to the deep audit (B) when **any** trigger is hit:

1. `scout` flags a `High` or `Critical` candidate, or marks a security/regression question uncertain.
2. Any sensitive surface is touched: `xade-computer`, `xade-remote`, `xade-runtime`, `xade-store`, `xade_core::proc`, auth/credential handling, child spawning/reaping, downloads/installers, temp dirs, or `Cargo.toml`/`Cargo.lock`.
3. Change size exceeds ~250 non-test lines, spans 3+ crates, or alters a protocol/wire/DB/IPC boundary.

---

## Pass 1: `scout` (Fast Signal Pass)

1. Read the full diff and list touched crates, files, and approximate non-test line count.
2. Sweep every changed file against all four lenses:
   - **Regressions:** removed guards or checks; altered state transitions (dormant/live actor, fork, rewind, multi-session routing, schedule runs); unknown CLI frames no longer skipped; missing fixtures, Translator tests, or core-flow e2e updates.
   - **Security (end-user PC safety):** CLI credentials or auth output (`auth status`, `account/read`) read/logged/persisted beyond login state and display label; vendor binary patched/wrapped/proxied/exposed; `scope::may_read` bypassed; child processes spawned outside `xade_core::proc` or not reaped; shell/arg/path/symlink risks; `xade-remote` (auth gate, DTLS pinning, upload cap/sanitization, redaction); `xade-computer` (token, Xade-window guard, single lease); unpinned or unverified downloads; unsafe temp dir permissions.
   - **Architecture & conventions:** crate DAG violations (`xade-acp` naming a provider; non-`xade` crate naming concrete providers); `libc`/`os::unix` outside `xade_core::proc`; SQLite writes outside the writer thread or message `WriteOp`s outside session actors; persisting deltas; `unwrap`/`expect` outside tests/startup; unpinned versions (must be `=x.y.z`) or unapproved dependency swaps/upgrades; traits with only one impl; hardcoded UI colors/radii (must use `settings/theme.rs`) or UI strings (must use `i18n::t()`); swallowed errors; logging prompt/message text above `debug`.
   - **Performance:** blocking I/O or heavy work on the UI thread; startup/interaction latency; unbounded queues/loops/allocations; redundant clones or repaints; SQLite query/index regressions; broadcast coalescing/hop-cap regressions.
3. Produce a compact **Triage Packet** (no final verdict, no formatting nits already enforced by `rustfmt`/`clippy`):

```markdown
## Triage Packet (`scout`)

- **Surface:** <crates / files / ~N non-test lines>
- **Sensitive surfaces touched:** <list or "none">
- **Escalation triggers hit:** <none | list trigger # and reason>
- **Wiki pages checked:** <list>

### Candidate Findings
| ID | Lens | Est. Severity | Location | Candidate Issue |
|---|---|---|---|---|
| S1 | Security | High | `path:line` | One-line concrete risk |

### Open Questions / Blind Spots
- <Anything needing deeper cross-file tracing by `lead`>
```

---

## Pass 2: `lead` (Verification, Deep Audit & Verdict)

1. **Read the Triage Packet** from `scout` (do not redo a clean full-diff mechanical sweep unless the packet is missing or incomplete).
2. **Verify every candidate** against the actual diff and callers: mark each `Confirmed`, `Downgraded` (with reason), or `Rejected` (false positive, with reason).
3. **Choose depth pragmatically:**
   - **No triggers hit (fast path):** Confirm scope, check one blind spot (below), and proceed to the final report.
   - **Triggers hit (deep path):** Run an adversarial deep audit **only on the triggered areas**:
     - *Regressions:* trace cross-crate callers, error/shutdown paths, cancel/interrupt/drop ordering, persistence invariants, and backwards compatibility (e.g., phone `protocol_version`, older desktop `hello`, unknown CLI frames).
     - *Security (end-user PC safety):* threat-model untrusted input (CLI output, remote frames, uploads, paths, symlinks/TOCTOU, shell quoting, child lifetime on close/exit/parent death, credential leakage in logs/errors/copy text).
     - *Architecture & conventions:* verify crate boundaries, single-writer/single-actor ownership, exact pinning, and whether `wiki-llm/` or `CHANGELOG.md` genuinely needs updating.
     - *Performance:* inspect frame/UI hot paths, lock contention, blocking calls in async tasks, and unbounded memory/disk growth.
4. **Blind-spot check (always):** Look for at least one class of issue `scout` commonly misses—removed guards, missing cleanup/reaping, silent error swallowing, or missing tests for changed behavior.
5. **Calibrate severity** (deduplicate overlapping findings under the highest applicable severity):
   - **`Critical`:** Exploitable PC-safety/security issue, credential leak, data loss/corruption, or broken core invariant.
   - **`High`:** Clear regression in a core flow, unguarded security boundary, crash/panic path in production, or broken crate/ownership invariant.
   - **`Medium`:** Real edge-case bug, measurable performance regression, missing required test/fixture, or convention violation with practical impact.
   - **`Low`:** Minor maintainability, clarity, or non-blocking hygiene issue.
6. **Optional local checks:** Stay read-only by default. If reviewing a local checkout and a check resolves uncertainty, run only targeted checks (e.g., `cargo clippy` or unit tests for touched crates). Never run the full live e2e suite unless explicitly asked.

---

## Verdict Rule

- **`REQUIRE CHANGES`** if **any** confirmed finding is **`Critical`** or **`High`**, or if multiple `Medium` findings compound into real risk.
- **`APPROVE`** if confirmed findings are only **`Low`** (or isolated non-blocking **`Medium`** items called out as follow-ups).

---

## Final Output Format (`lead`)

Always lead with the summary and verdict before individual findings.

```markdown
## Summary

- **Verdict:** `APPROVE` | `REQUIRE CHANGES`
- **Audit path:** Fast verification | Deep audit (triggers: <list>)
- **Findings:** Critical: N | High: N | Medium: N | Low: N
- **Overview:** <1–2 sentences on the PR's main risk or why it is safe to merge.>

## Findings

### [Critical|High|Medium|Low] <Short title>
- **Lens:** Regressions | Security | Architecture/Conventions | Performance
- **Location:** `path:line`
- **Origin:** `scout` (S#) | `lead`
- **Issue & impact:** <Concrete failure scenario or risk to users' PCs/app.>
- **Fix:** <Minimal, specific change.>

*(Order strictly from `Critical` down to `Low`. Omit empty severities.)*

## Triage Disposition (`scout` candidates)
- Confirmed: <IDs or "none"> | Downgraded: <IDs> | Rejected (false positive): <IDs with brief reason>

## Verified / Not Checked
- **Verified:** <Files, invariants, or targeted checks actually run>
- **Not checked:** <What could not be verified, e.g., live CLI / OS-specific behavior>
```
