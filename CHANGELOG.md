# Changelog

All notable changes to this plugin. Versions follow the `Cargo.toml` version, which is also the
`targetAbi`-independent plugin version reported by `/Plugins`.

## 0.1.0

First release: the Jellyfin plugin, reimplemented as a Ferrofin WASM component.

**Metadata**
- Matches a library item to a Stash scene by recorded provider id, then exact file path
  (`scene_filter.path EQUALS`), then an unambiguous title hit.
- Submits overview, release year, community rating (`rating100`/20), parent + studio studios,
  tags mapped to genres or tags (`TagStyle`), `XXX` official rating and the scene id as a provider
  id.
- Records `("Stash", <scene id>)` on each item, so a later contract that can write titles can fill
  them without re-matching.

**Artwork**
- Scene screenshot as Primary + Backdrop. Candidates authenticate in the query string
  (`?apikey=…`) because the host's image downloader sends no headers and refuses redirects, and
  Stash answers an unauthenticated screenshot request with `302 → /login`.

**Collections and playlists**
- Scheduled task "Build collections and playlists": groups the library by Stash tag, matches an
  existing container by name, appends only what is missing (idempotent), and resumes across runs
  through a stored cursor with `LimitContainers` tags examined per run.
- Written through the server's own API: the plugin contract's `create-collection` only touches
  collections the plugin itself created, and there is no playlist capability at all.

**Settings and diagnostics**
- Settings page with a live "Test connection" button.
- Admin-only `/Plugins/<id>/web/test` (Stash version + status) and `/web/lookup?path=|title=`
  (preview the exact mapping, provider id and artwork URL) — no library scan required.

**Not possible at `ferrofin:plugin@0.5.0`**
- Titles, premiere dates and cast: `metadata-result` has no `name` / `premiere-date` / `people`.
- Trickplay from Stash previews: the server generates its own sprite grid; there is no import path.
- Studio collections: library item queries cannot filter by studio.
