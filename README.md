# wallplan

**See how your app fits together, from one binary.**

wallplan scans a codebase (one repo or several side by side) and draws an interactive map of it: every part,
package, file and web request with a plain-English name, the imports and requests between them, a health check,
and guided flows. It runs on its own, or with an AI coding agent (Claude Code, Codex, pi, or any command) to
write the plain-English names and answer questions about the code.

> wallplan is a fork and Rust rewrite of [Floorplan](https://github.com/haydenschmitty/floorplan) by Hayden Smith,
> used under the MIT license. The original JavaScript implementation is kept in `skills/floorplan/` as the
> reference while the port is in progress.

## What's different from Floorplan

| | Floorplan | wallplan |
|---|---|---|
| Runs as | a Claude Code / Codex plugin (Node scripts) | one standalone binary, plus agent integrations |
| Huge codebases | the whole map is pasted into one HTML file | streamed NDJSON; the viewer loads one board at a time |
| Grouping | parts you write, and folder chips | also **packages** found from the code (crates, npm workspaces, Python packages, Go modules, Maven/Gradle, .csproj, folders), drawn as collapsible boxes |
| Agents | Claude Code, Codex | Claude Code, Codex, **pi**, any command, or the Anthropic API directly |
| Your changes | a few JSON files | everything in SQLite (`wallplan.db`): comments, edits, flows, card positions, dismissals, with history and undo |

Existing Floorplan maps (`floorplan/architecture.json`, `floorplan/descriptions/`) are read in place.

## Quick start

```bash
cargo install --path crates/wallplan
wallplan map path/to/your/app        # scan, starter architecture, build, open
```

With an agent installed, let it write the plain-English names:

```bash
wallplan describe --run --engine claude   # or codex, pi, api
```

No codebase handy? `wallplan demo` writes a made-up online shop (a web app, an API it calls, background jobs and a
shared package, about 270 files) to a temp folder, maps it and opens it. `--scale 60` makes it about 2,500 files.

## Finding your way around the map

The map starts with a few big parts and never shows more than 7 things at one level; bigger levels are split into
named groups (by package and folder first, then by which files use each other).

- **Double-click** a card (or Enter) to zoom into it; the breadcrumb or Backspace zooms back out.
- **+** on a card (or Space) opens it in place, so you see inside it next to everything else; open as deep as you like.
- Lines join whatever is visible on each end. Only the strongest show at first; hover a card for all of its lines.
- What you opened is remembered, and renamed groups keep their names when the map is rebuilt.

## Commands

```
wallplan scan | build | refresh | init | describe [--run] | map | demo | serve | export | query | engines | nas
wallplan --map-dir DIR ...      # keep the map outside the codebase (also WALLPLAN_MAP_DIR)
wallplan --no-nas ...           # don't sync with the NAS this run (also WALLPLAN_NAS=0)
```

## On a home server

`wallplan serve --lan --stay` lets any device on your home network open the map at
`http://<the machine's address>:4378`. Anything from outside your network is refused (only private addresses get
in), and it keeps running when idle. To run it as a service on a Linux box (systemd), on that box:

```bash
scripts/install-service.sh ~/code/my-app 4378      # one per codebase, each on its own port
```

It installs `wallplan`, maps the codebase, refreshes the map each time the service starts, and starts on boot.
Note that anyone on your network can use the map's Ask bar, which runs the box's agent over that code.

## Sharing maps through a NAS

With several devices and a NAS running nasd (a small HTTP file API), a map is
built once per git commit and every device uses it, with the same comments, edits, card positions and flows.
It's on by itself once a key is configured; nothing in the repo holds the address or the key:

```bash
mkdir -p ~/.config/wallplan
echo 'http://nas.local:8440/nas/v1' > ~/.config/wallplan/nasd-url    # or WALLPLAN_NAS_URL
echo '<your nasd key>'             > ~/.config/wallplan/nasd-key    # or NASD_KEY
chmod 600 ~/.config/wallplan/nasd-key
```

When `wallplan map` finds no map of your exact checkout on the NAS, it shows the newest earlier one (its commit,
the commit's date, which device built it and when, and how many commits behind it is) and asks whether to build a
new one; `--rebuild` builds without asking and `--use-latest` uses the older map. When the checkout is mapped already
it says it's up to date, and points out a newer map of the branch that you haven't pulled yet.

Then `map`, `build`, `refresh`, `serve` and `demo` pull first and push after. When the NAS already has the map
for this commit (and the same architecture and descriptions), it's downloaded instead of scanning the code; a map
built here is uploaded for the others. `serve` sends changes about 10 seconds after the last one and checks for
other devices' changes every 30 seconds, refreshing open tabs. With no key, or the NAS not answering, everything
works locally and one line says the sync was skipped.

```
wallplan nas status | pull | push | ls [root]    # what the NAS holds and what's waiting to sync
wallplan --no-nas map                            # not this time (also WALLPLAN_NAS=0)
wallplan --nas-project NAME ...                  # the project's folder name (default: the git remote's repo name)
```

On the NAS, each codebase has a folder: `maps/<commit>/…` (never changed once written), `branches/<branch>.json`,
`shared/` (architecture.json, descriptions), and `wallplan.db` (user data only), written under a lock file.
Changes made on two devices at once are merged: the newest change to each thing wins and deletions stick. The
demo's map is shared as `demo-shop`.

## Testing

```bash
scripts/test.sh           # everything: Rust tests, lint, and headless Chrome on a stand-in server, an export and the demo
scripts/test.sh --quick   # Rust tests and lint only, no Chrome
cargo test -p wallplan --test nas_e2e -- --ignored --nocapture   # once, against your real NAS (a throwaway folder)
```

The tests never touch a real NAS (`scripts/test.sh` sets `WALLPLAN_NAS=0`; the sync tests use a stand-in nasd).

The browser suite (`crates/wallplan-viewer/tests/browser`) saves a screenshot of every step; the script prints where.

See [docs/rust/CONTRACT.md](docs/rust/CONTRACT.md) for how the crates fit together.

## Status

Work in progress.

## License

MIT. See [LICENSE](LICENSE). Floorplan is © 2026 Hayden Smith. Bundled: elkjs (EPL-2.0), Inter and JetBrains
Mono (SIL Open Font License).
