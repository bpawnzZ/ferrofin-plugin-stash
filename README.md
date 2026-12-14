# Stash for Ferrofin

**A Stash metadata provider for [Ferrofin](https://github.com/mangoleaf/ferrofin)** — the Rust
reimplementation of the Jellyfin server. It matches library items to Stash scenes and pulls their
details, rating, date, studios, tags, poster and — with the bundled task — groups your library into
tag collections and playlists.

A port of [DirtyRacer1337/Jellyfin.Plugin.Stash](https://github.com/DirtyRacer1337/Jellyfin.Plugin.Stash)
for Jellyfin. Ferrofin has no .NET runtime, so the original plugin cannot load there at all; this is
the same plugin reimplemented as a sandboxed WebAssembly component against Ferrofin's plugin
contract (`ferrofin:plugin@0.5.0`).

```
Ferrofin 1.5.x     plugin ABI ferrofin:plugin@0.5.0
Stash              v0.30+ (GraphQL API, API key)
Platform           any Ferrofin host; the plugin is arch-independent
```

## Features

| | |
|---|---|
| **Metadata** | overview, release year, community rating (Stash `rating100`/20), studios (parent + studio), tags → genres *or* tags, `XXX` official rating, Stash scene id recorded as a provider id |
| **Artwork** | the scene screenshot as Primary + Backdrop |
| **Matching** | recorded provider id → exact file path → unique title hit |
| **Collections & playlists** | a scheduled task groups the library by Stash tag and builds/extends containers, idempotently |
| **Settings page** | endpoint, key, tag style, matching mode, container thresholds, with a live "Test connection" button |
| **Diagnostics** | admin-only routes to test a Stash connection and preview the exact mapping an item would get — no library scan needed |

Sandboxed by design: the plugin has no filesystem and no network of its own. Every Stash call goes
through the host's `http-fetch`, and the destinations it may reach are declared in the artifact
(`egress = ["*"]` here, because the Stash endpoint is user-configured).

## Install

### From the plugin repository (recommended)

1. **Dashboard → Plugins → Repositories**, add:

   ```
   https://bpawnzz.github.io/ferrofin-plugin-stash/manifest.json
   ```

2. **Dashboard → Plugins → Catalog**, install **Stash**, then restart Ferrofin.
3. Grant the plugin access to a Stash that lives on your LAN or on the same Docker network —
   private and loopback addresses are denied to plugins by default. In your Ferrofin environment:

   ```yaml
   environment:
     - FERROFIN_WASM_PRIVATE_HTTP_ALLOW=57b8ef5d-8835-436d-9514-a709ee25faf2
   ```

   That value is this plugin's id (the same GUID the upstream Jellyfin plugin used). `*` grants
   every plugin. This is an operator-only setting: it must be set in `config.toml` or the
   environment, never from an admin session.
4. Restart the container (`docker compose up -d --force-recreate` — a plain restart does not
   re-read `environment:`).

### Manual

```sh
git clone https://github.com/bpawnzZ/ferrofin-plugin-stash
cd ferrofin-plugin-stash
./build.sh                       # needs rustup; rust-toolchain.toml adds wasm32-wasip2
cp dist/ferrofin_plugin_stash.wasm \
   <ferrofin-data-dir>/plugins/57b8ef5d-8835-436d-9514-a709ee25faf2.wasm
```

Name the file after the **plugin id**, not the crate. Ferrofin recognises an installed WASM plugin
by `<plugin-id>.wasm` in `plugins/`; drop it under any other name and it still loads, but a later
catalog install of the same plugin is refused with *"plugin id … belongs to a compiled-in extension"*
because the server cannot tell it apart from a built-in.

Restart Ferrofin. The load is confirmed in the log:

```
INFO ferrofin_wasm: loaded wasm plugin plugin="Stash" plugin_id=57b8ef5d-… version="0.1.0"
```

## Set it up

### 1. Configure the plugin

**Dashboard → Plugins → Stash → Settings**

| Setting | Default | Meaning |
|---|---|---|
| `StashEndpoint` | `http://stash:9999` | Base URL of Stash **as Ferrofin sees it**. Two containers on the same Docker network: `http://stash:9999`. Host-installed Stash: `http://<lan-ip>:9999` |
| `StashAPIKey` | *(empty)* | Stash → Settings → Security → API Key |
| `TagStyle` | `Genre` | Where Stash tags land: `Genre`, `Tag`, or `Disabled`. Container building requires `Genre` |
| `AddDisambiguation` | `false` | Append a performer's disambiguation to the name |
| `UseFilePath` | `true` | Match by exact file path first (recommended; see below) |
| `FerrofinUrl` | `http://127.0.0.1:8096` | This server's own API, used by the container task |
| `FerrofinApiKey` | *(empty)* | Admin API key — required for collections and playlists |
| `BuildCollections` / `BuildPlaylists` | `true` / `true` | Which containers the task builds |
| `MinCountCollections` / `MinCountPlaylists` | `3` / `5` | Minimum items for a tag to become a container |
| `LimitContainers` | `40` | Tags examined per task run (the work is resumable) |

Press **Test connection** — it runs a GraphQL `version`/`systemStatus` call through the plugin and
prints Stash's answer.

### 2. Enable the provider for a library

A named metadata provider only runs for libraries that list it:
**Dashboard → Libraries → (your library) → Metadata downloaders → tick Stash**. Leave every other
fetcher as it is; the plugin runs at its configured rank and fills only what the others left empty.

Path matching is the reliable mode: Stash must see the media at the **same absolute path** Ferrofin
does (both `/media/stash/…`). If the paths differ, matching falls back to a title search, which only
accepts an unambiguous hit.

### 3. Build collections and playlists (optional)

**Dashboard → Scheduled Tasks → "Build collections and playlists"** groups the library by Stash tag:

- an existing container is matched **by name** and only missing items are appended, so re-runs are
  no-ops;
- each run examines `LimitContainers` tags and resumes from a stored cursor — run it again to
  continue;
- collections and playlists are written through the server API, because the plugin contract has no
  playlist capability and `create-collection` only ever touches collections the plugin created.

## What it cannot do

These are limits of the Ferrofin plugin contract (`ferrofin:plugin@0.5.0`), not of this plugin.

- **No titles, premiere dates or cast.** `metadata-result` carries overview, year, rating, genres,
  tags, studios, tagline, official rating and provider ids — there is no `name`, `premiere-date` or
  `people` field, so a library fed only by this plugin shows file names. Items keep the Stash scene
  id, so a later ABI extension can fill them without re-matching.
- **No trickplay from Stash previews.** Jellyfin trickplay is a sprite grid the server generates
  itself; there is no import path for Stash's preview clips, and the contract has no trickplay write.
  Enable *trickplay image extraction* per library and Ferrofin generates it from the media file.
- **No studio collections.** Library item queries cannot filter by studio; tag collections only.

## Troubleshooting

**The plugin is not in the list.** Check the log for `loaded wasm plugin`; a component built against
a different contract version is refused with both versions named. `.NET` plugin folders from a
Jellyfin install (`*.dll` in `plugins/`) are inert — Ferrofin never loads assemblies.

**`http-fetch` refused / "private destination".** The endpoint is a private address and
`FERROFIN_WASM_PRIVATE_HTTP_ALLOW` does not list this plugin's id.

**Artwork is missing.** The host downloads image URLs itself and refuses redirects; Stash answers an
unauthenticated screenshot request with `302 → /login`. This plugin therefore hands over
`/scene/<id>/screenshot?apikey=…`, which answers `200 image/jpeg`. A `401` means the API key in the
settings is wrong.

**Catalog install refused: "plugin id … belongs to a compiled-in extension".** An older copy of
this plugin is in `plugins/` under a name that is not `<plugin-id>.wasm`. Rename it, restart, then
install again.

**`wasm trap: interrupt` on the container task.** The run exceeded the plugin call budget; lower
`LimitContainers` and run it again — the cursor keeps the work resumable.

**Stale studios/rows in the web UI after a library reset.** Client caches, not the server: the
KefinTweaks suite keeps data in an IndexedDB named `KefinTweaksCache` (24 h TTL). Compare against
the server (`/Studios`, `/Genres`, `/Items?Recursive=true`), then
`indexedDB.deleteDatabase('KefinTweaksCache'); location.reload(true);`

**Diagnostics without a scan.** Admin-only:

```sh
TOKEN=…; PLUGIN=57b8ef5d8835436d9514a709ee25faf2
curl -s -X POST "http://127.0.0.1:8096/Plugins/$PLUGIN/web/test" -H "X-Emby-Token: $TOKEN"
curl -s "http://127.0.0.1:8096/Plugins/$PLUGIN/web/lookup?path=/media/stash/example.mp4" \
  -H "X-Emby-Token: $TOKEN"
```

`/test` reports Stash's version and status; `/lookup` prints exactly what the plugin would submit
for a path (or `?title=`) — the mapping, the provider id and the artwork URL.

## Development

```sh
./build.sh                                   # → dist/<crate>.wasm
cargo build --release --target wasm32-wasip2 # the build.sh line, without the copy
```

- `src/lib.rs` — the whole plugin: config, GraphQL, mapping, settings page, `/test`, `/lookup`,
  container task.
- `wit/ferrofin-plugin.wit` — the vendored contract. Keep it in step with the server; the world
  version is both the refusal check at load and the `targetAbi` in the manifest.
- `Cargo.toml` — identity lives in `[package.metadata.ferrofin]` (guid, name, description, owner,
  category, egress); `build.rs` compiles those values in so the artifact and the catalog entry can
  never disagree.
- Releases are automatic: bump `version` and merge to `main`; the workflow builds the component,
  publishes a GitHub Release with the `.wasm`, and regenerates `site/manifest.json` on the
  `gh-pages` branch (enable Pages once: Settings → Pages → deploy from `gh-pages`).
- `AGENT.md` — the operational runbook: traps found on a live host, API shapes that matter, and
  what was verified versus assumed.

## Credits & licence

Ported from **[DirtyRacer1337/Jellyfin.Plugin.Stash](https://github.com/DirtyRacer1337/Jellyfin.Plugin.Stash)**
(GPL-3.0): the matching strategy, the GraphQL queries and the tag/style semantics are theirs.
Skeleton and release tooling from
**[mangoleaf/ferrofin-plugin-template](https://github.com/mangoleaf/ferrofin-plugin-template)**.
Ferrofin itself is by [mangoleaf](https://github.com/mangoleaf/ferrofin).

GPL-3.0-only — see [LICENSE](LICENSE).
