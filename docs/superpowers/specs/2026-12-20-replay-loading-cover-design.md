# Replay loading cover (#374)

## Why

While a replayed page loads, indice's "Loading the archived page…" card and ReplayWeb.page's own loading animation show at once and can overlap, and indice's card only appears for the first page. Readers should see one indicator, for every page they open, and not a half-drawn page beneath it.

## Goals

- One loading indicator: an opaque cover over the whole replay area, with a spinner and the existing text.
- Shown for every navigation in the frame, not only the first page.
- Slow-load wording after 8 s; give up after 90 s.

## Non-goals

- Sending readers to the live site when a page isn't archived (LIL does; it doesn't fit indice).
- Removing Google's `async-hide` class (a separate question).
- Any change to how wabac finds resources (#313, #373).

## Anti-goals

- Archived script must not be able to keep a page hidden. Its messages share the agent's origin and are suggestions only (DESIGN.md, "Threat Model").
- The cover must not hide ReplayWeb.page's "not found" message.

## Approaches considered

1. **Keep the floating card, add the cover only for later pages.** Leaves two indicators on the first page. Rejected.
2. **Rate-limit how often `loading` can raise the cover again** (the issue's first idea). A hostile page can still wait out each 90 s timeout and raise it again, so the page is hidden almost all the time. Rejected.
3. **Chosen: a give-up turns the cover off for the rest of the viewer visit.** One rule, easy to explain. It does not stop a page that alternates `loaded` and `loading` from staying mostly covered, but that gives archived script nothing it lacks: it already controls everything drawn in the replay area and could draw its own endless spinner. The limit is there so a page that never reports `loaded`, through a bug or a missing resource, doesn't stay hidden.

## Design

- **viewer.css:** `#replay-loading` fills `#replay-container` (`inset: 0`), opaque `--page` background, spinner and text centred, takes clicks while shown.
- **agent.js:** replace `watchFirstLoad` with a per-navigation watcher:
  - The first page is treated as a navigation that has already started.
  - On `rwp-page-loading` with `loading: true`, post `loading`, then poll (500 ms) for a replayed document other than the one in place, with `readyState` `complete`, and post `loaded`. Not waiting for `loading: false`: ReplayWeb.page never sends it for a non-HTML page reached by a link (found in review).
  - On `loading: false`, poll for any complete document; with `replayNotFoundError`, post `loaded` at once.
- **viewer.js:** the cover starts shown (as now). `loading` shows it and starts the timers only if it was hidden (a `loading` while shown changes nothing, or a page repeating it would never reach the give-up); `loaded` hides it. After 8 s the text becomes `viewer-loading-slow`; after 90 s the cover hides and is disabled for the rest of the visit, ignoring later `loading` messages. With the slow text, a "Show the page" button (`viewer-loading-show`) uncovers the page until the next one, for navigations that start and never finish (found in review).
- **Copy:** existing `viewer-loading` and `viewer-loading-slow` strings; check `viewer-loading-slow` still reads right at 8 s.
- **Tests (tests/browser.rs):** the cover hides the frame while shown; it returns for a second page reached by a link and goes once that page loads; a page that never reports `loaded` is uncovered at the time limit (timings made shortenable for the test, or the give-up tested via the disable rule); a not-found page drops the cover.
- **Docs:** DESIGN.md's replay/threat-model text about the loading notice, citing the tests.

## Left to the builder

How the timeouts are shortened for the browser test, exact markup for centring, and the polling structure in agent.js.
