# Browser tests for the grouped view

Headless Chrome, driven over the DevTools protocol with plain node (18+). There is nothing to install: no npm and no
Puppeteer. They check the grouped view from `docs/rust/VIEW.md` in a real browser.

```sh
cd crates/wallplan-viewer/tests/browser
node run.mjs                                   # mock server + self-contained export
node run.mjs --out /some/dir --files 3000      # keep screenshots there; bigger synthetic map
node run.mjs --only export                     # just one kind of page
node run.mjs --real 'http://127.0.0.1:7777/?t=<token>'   # also a running `wallplan serve`
```

Chrome is found at the usual macOS path. Set `CHROME=/path/to/chrome` to use a different one. Each run writes
screenshots (`<page>-<step>.png`) and a `summary.json` with timings to `--out`. It exits non-zero if a check fails.

## Files

| file | what it is |
| --- | --- |
| `run.mjs` | Renders the pages with `cargo run -p wallplan-viewer --example render_page`, starts the mock, runs the suite on each page |
| `grouped-view.test.mjs` | The suite. It runs alone too: `node grouped-view.test.mjs <url> <shot dir> <name> [--live]` |
| `mock-server.mjs` | A stand-in for `wallplan serve`: `/api/view`, `/api/view-state`, search, comments, edits, positions, undo, flows, events. Everything is in memory. `GET /__log` shows what the page sent |
| `tree.mjs` | A synthetic codebase (`synthGraph`) and a JS version of the server's grouping (`buildTree`): at most 7 per level |
| `cdp.mjs` | A small DevTools-protocol client: launch, navigate, eval, mouse, keys, screenshots, console errors |

## What it checks

1. The top level shows at most 7 cards. Groups look different and show their count.
2. Double-clicking zooms in, the crumbs show the path, and Backspace zooms out.
3. Opening a card in place moves the lines into its children with the same total weight. It works 3 levels deep, with at most 7 per box, and the rest of the board stays on screen.
   Names stay readable: at least 10.5 px on screen. The camera stops at zoom 0.75 and moves to the opened card rather than fitting everything.
   A crowded board (more than 25 lines) draws its 15 strongest lines and shows an "N more connections · Show all" note. Hovering a card brings all of its lines forward.
4. Closing everything puts every card back within 40 px. In practice it is 0 px.
5. The open cards survive a reload: in localStorage for the export, through `/api/view-state` when live.
6. Keyboard: the arrows move, Space opens in place, Enter zooms in, Backspace zooms out, and `/` searches. A search result is revealed by opening its ancestors.
7. A flow step opens the boxes its files are in.
8. A group can be renamed like any card (live only).
9. There are no console errors.

To watch it run, set `CHROME` to a wrapper that drops `--headless`. To print the page's console, set `VERBOSE=1`.
