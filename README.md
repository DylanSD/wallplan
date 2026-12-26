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

## Commands

```
wallplan scan | build | refresh | init | describe [--run] | map | serve | export | query | engines
```

See [docs/rust/CONTRACT.md](docs/rust/CONTRACT.md) for how the crates fit together.

## Status

Work in progress on the `rust-rewrite` branch.

## License

MIT. See [LICENSE](LICENSE). Floorplan is © 2026 Hayden Smith. Bundled: elkjs (EPL-2.0), Inter and JetBrains
Mono (SIL Open Font License).
