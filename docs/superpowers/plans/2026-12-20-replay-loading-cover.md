# Replay Loading Cover Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One opaque loading cover over the replay area, shown for every navigation in the frame, giving up after 90 s (#374).

**Architecture:** The viewer (`viewer.js`, app origin) owns the cover and its timers and treats the frame's `loading`/`loaded` messages as suggestions. The frame agent (`agent.js`, replay origin) turns ReplayWeb.page's `rwp-page-loading` events plus the replayed document's `readyState` into those messages.

**Tech Stack:** plain JS (no build), CSS, Rust browser tests with thirtyfour (`crates/indice-lib/tests/browser.rs`, `#[ignore]`d, run against chromedriver).

**Spec:** `docs/superpowers/specs/2026-12-20-replay-loading-cover-design.md`

## Global Constraints

- Slow-load text (`viewer-loading-slow`) after 8 s; give up after 90 s. Constants: `SLOW_MS = 8000`, `GIVE_UP_MS = 90000` in `viewer.js`.
- After a give-up, the cover ignores every later `loading` for the rest of the viewer visit.
- Timers start only when the cover goes from hidden to shown; a `loading` while already shown changes nothing (otherwise a page repeating `loading` never reaches the give-up).
- No new locale strings; existing `viewer-loading`, `viewer-loading-slow`.
- Comments explain why; docs present tense; DESIGN cites tests.
- Browser run: `chromedriver --port=9515` (`~/.cache/selenium/chromedriver` or `scripts/fetch-browser.sh`), then `cargo test -p indice-lib --test browser -- --ignored <name>`.

## Review Focus

1. A same-document navigation (pushState, hash) that makes ReplayWeb.page send `loading: true` but no new document: the cover should still drop (the document is complete after `loading: false`).
2. PDFs and non-HTML pages: the cover should drop (their document reports `complete`, as the first-page check already relied on).
3. Rapid clicks (a second `loading: true` before the first page finished): one cover, dropped once the latest page completes.
4. A page whose `loading: false` never arrives: the cover gives up at 90 s.
5. Reduced motion: spinner static (existing rule kept).

---

### Task 1: Opaque cover and viewer timers

**Files:**
- Modify: `crates/indice-lib/static/replay/viewer.css` (the `#replay-loading` block)
- Modify: `crates/indice-lib/static/replay/viewer.js` (the loading section)
- Test: `crates/indice-lib/tests/browser.rs`

**Interfaces:**
- Consumes: `indice-replay` events with `detail.type` of `"loading"` or `"loaded"` (already dispatched by the viewer's message channel).
- Produces: `#replay-loading` shown/hidden via `hidden`; messages `{type: "loading"}` raise it.

- [ ] **Step 1: Write the failing test** `a_page_that_keeps_saying_loading_is_uncovered_after_the_time_limit`: a WACZ from `wacz_of_page` of a page whose script finds `/replay-frame` (as `PROBING_PAGE` does) and, every 5 s from 3 s after load, `host.eval`s a `parent.postMessage({indice:'replay', type:'loading'}, app)`. Assert, in the viewer:
  - at ~15 s: cover shown; its `getBoundingClientRect()` equals `#replay-container`'s; computed background alpha is 1; text equals the `viewer-loading-slow` English string.
  - polling to 100 s from opening: cover becomes hidden.
  - 10 s later (messages still arriving): cover still hidden.
- [ ] **Step 2: Run it.** Expected: FAIL at the first assertion (the card is not the container's size).
- [ ] **Step 3: Implement.** CSS: `inset: 0`, flex centred, opaque `var(--page)`, no border/shadow, clicks taken (drop `pointer-events: none`), keep spinner and reduced-motion rule. JS: `showLoading()` (no-op if shown or `gaveUp`; sets text to `viewer-loading`, starts the `SLOW_MS` and `GIVE_UP_MS` timers), `hideLoading()`, `giveUp()` (hide, `gaveUp = true`). The page opens shown, so start the timers at load as now. Update the comments on both blocks.
- [ ] **Step 4: Run the new test and `browser_renders_archived_page`.** Expected: both PASS.
- [ ] **Step 5: Commit** (ask Ed first): `Cover the replay area while a page loads`.

### Task 2: Agent reports every navigation

**Files:**
- Modify: `crates/indice-lib/static/replay/agent.js` (replace `watchFirstLoad`; header comment)
- Test: `crates/indice-lib/tests/browser.rs`

**Interfaces:**
- Consumes: `rwp-page-loading` on `<replay-web-page>`, `detail = {loading: boolean, replayNotFoundError?: boolean, url, ts}`; `findReplayDoc(document, 0)`.
- Produces: posts `send("loading", {})` and `send("loaded", {})`.

- [ ] **Step 1: Write the failing tests.**
  - Extend `drive_and_check` after the first page has loaded: in the replay frame dispatch `rwp-page-loading` `{loading: true}` on the element; assert the cover is shown within 5 s; dispatch `{loading: false}`; assert hidden within 5 s.
  - `a_page_not_in_the_crawl_is_not_covered`: open `/crawl/{id}/20260609213407/https://storymaps.arcgis.com/not-captured` on `a.wacz`; assert the cover is hidden within 20 s. (If this passes before the change, keep it as a pin and note it in the ledger.)
- [ ] **Step 2: Run them.** Expected: the extended `browser_renders_archived_page` FAILS (cover never re-shown).
- [ ] **Step 3: Implement `watchLoads()`** in `agent.js`: state `waiting` (starts `true`, the first page). On `loading: true`: `waiting = false-until-done`, post `loading`. On `loading: false`: if `replayNotFoundError`, post `loaded`; else start polling (500 ms) for a replayed document with `readyState === "complete"`, post `loaded`, stop. The first page polls from init as now. Only one poll timer at a time; a new `loading: true` cancels it.
- [ ] **Step 4: Run the browser suite** (`-- --ignored`). Expected: all PASS.
- [ ] **Step 5: Commit** (ask Ed first): `Report loading for every page replayed, not only the first`.

### Task 3: Docs

**Files:**
- Modify: `DESIGN.md` (~line 1373, the viewer's loading notice)

- [ ] **Step 1:** Describe the cover in present tense: opaque, every navigation, 8 s / 90 s, a give-up turns it off for the visit, and why it is safe (an archived page already controls everything drawn in the replay area, so covering it gives archived script nothing new; the limit stops a page that never reports from staying hidden). Cite the tests by name.
- [ ] **Step 2:** `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --locked`. Expected: clean.
- [ ] **Step 3: Commit** (ask Ed first): `Describe the replay loading cover`.
