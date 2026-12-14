//! Stash metadata provider for Ferrofin — the WASM port of
//! github.com/DirtyRacer1337/Jellyfin.Plugin.Stash.
//!
//! What survives the port, and what does not, is decided by the Ferrofin 0.5
//! plugin contract (`wit/ferrofin-plugin.wit`): `metadata-result` carries
//! overview / year / rating / genres / tags / studios / tagline /
//! official-rating / provider-ids — it has NO name, premiere-date or people
//! field, so scene titles, dates and performer links cannot be written by a
//! plugin. The scene id is recorded as a provider id and the rest is left to a
//! pipeline that writes through the HTTP API (s2p's `jellyfin` lane).
//!
//! The sandbox has no network of its own: every Stash call goes through
//! `host::http_fetch`, which refuses private/LAN destinations unless the
//! operator grants this plugin's id in `FERROFIN_WASM_PRIVATE_HTTP_ALLOW`.

// WIT's generated ABI functions flatten records into many arguments.
// Keep this allowance scoped to bindings so plugin code still gets the lint.
#[allow(clippy::too_many_arguments)]
mod bindings {
    wit_bindgen::generate!({
        // The vendored contract in this repo. Don't change this path.
        path: "wit",
        world: "plugin",
    });
}

use bindings::*;

// The host functions a plugin may call. This is the ENTIRE set.
use ferrofin::plugin::host;
use ferrofin::plugin::types::{HttpRequest, ItemQuery, LogLevel};
use serde::Deserialize;

const PLUGIN_ID: &str = env!("FERROFIN_PLUGIN_GUID");
const PLUGIN_NAME: &str = env!("FERROFIN_PLUGIN_NAME");

/// Selection set shared by every scene query (upstream `Consts.SceneQuery`).
const SCENE_FIELDS: &str = r#"
fragment S on Scene {
  id title details date rating100
  paths { screenshot }
  studio { name image_path parent_studio { name image_path } }
  tags { name }
  performers { id name disambiguation image_path }
}"#;

// ─── config ─────────────────────────────────────────────────────────────────

#[derive(Deserialize, Clone, Copy, PartialEq, Default)]
enum TagStyle {
    /// Stash tags land in Jellyfin Genres (upstream default).
    #[default]
    Genre,
    /// Stash tags land in Jellyfin Tags.
    Tag,
    /// Drop Stash tags entirely.
    Disabled,
}

#[derive(Deserialize)]
#[serde(default)]
struct Config {
    #[serde(rename = "StashEndpoint")]
    endpoint: String,
    #[serde(rename = "StashAPIKey")]
    api_key: String,
    #[serde(rename = "TagStyle")]
    tag_style: TagStyle,
    #[serde(rename = "AddDisambiguation")]
    add_disambiguation: bool,
    #[serde(rename = "UseFilePath")]
    use_file_path: bool,
    // Container building (tags -> collections / playlists), mirroring s2p's jfcollections.
    #[serde(rename = "FerrofinUrl")]
    ferrofin_url: String,
    #[serde(rename = "FerrofinApiKey")]
    ferrofin_api_key: String,
    #[serde(rename = "BuildCollections")]
    build_collections: bool,
    #[serde(rename = "BuildPlaylists")]
    build_playlists: bool,
    #[serde(rename = "MinCountCollections")]
    min_count_collections: u32,
    #[serde(rename = "MinCountPlaylists")]
    min_count_playlists: u32,
    /// Containers handled per run. A plugin task runs inside one host call, and
    /// the default call budget is 30 s — an unbounded pass over 500 tags traps
    /// with "wasm trap: interrupt". Re-runs skip what is already complete, so a
    /// limit simply means "do this many more".
    #[serde(rename = "LimitContainers")]
    limit_containers: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            endpoint: "http://stash:9999".to_owned(),
            api_key: String::new(),
            tag_style: TagStyle::Genre,
            add_disambiguation: false,
            use_file_path: true,
            ferrofin_url: "http://127.0.0.1:8096".to_owned(),
            ferrofin_api_key: String::new(),
            build_collections: true,
            build_playlists: true,
            min_count_collections: 3,
            min_count_playlists: 5,
            limit_containers: 40,
        }
    }
}

fn config() -> Config {
    serde_json::from_str(&host::get_config()).unwrap_or_default()
}

// ─── Stash models (only the fields the port uses) ───────────────────────────

#[derive(Deserialize, Default, Clone)]
struct Scene {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    details: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(rename = "rating100", default)]
    rating100: Option<i64>,
    #[serde(default)]
    #[allow(dead_code)]
    paths: Option<Paths>,
    #[serde(default)]
    studio: Option<Studio>,
    #[serde(default)]
    tags: Vec<Named>,
    #[serde(default)]
    #[allow(dead_code)]
    performers: Vec<Performer>,
}

/// Stash's own screenshot URL is selected for parity but never used: it carries
/// Stash's loopback host and redirects unauthenticated, so the plugin builds
/// `{endpoint}/scene/{id}/screenshot?apikey=…` instead.
#[allow(dead_code)]
#[derive(Deserialize, Default, Clone)]
struct Paths {
    #[serde(default)]
    screenshot: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
struct Studio {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    parent_studio: Option<Box<Studio>>,
}

#[derive(Deserialize, Default, Clone)]
struct Named {
    #[serde(default)]
    name: Option<String>,
}

/// Selected for parity with upstream's query and for the day the contract
/// grows a people field; the 0.5 `metadata-result` cannot carry cast.
#[allow(dead_code)]
#[derive(Deserialize, Default, Clone)]
struct Performer {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    disambiguation: Option<String>,
}

// ─── GraphQL ────────────────────────────────────────────────────────────────

fn graphql(
    cfg: &Config,
    query: &str,
    vars: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let url = format!("{}/graphql", cfg.endpoint.trim_end_matches('/'));
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    if !cfg.api_key.is_empty() {
        headers.push(("ApiKey".to_owned(), cfg.api_key.clone()));
    }
    let body = serde_json::json!({ "query": query, "variables": vars }).to_string();
    let resp = host::http_fetch(&HttpRequest {
        method: "POST".to_owned(),
        url,
        headers,
        body: Some(body.into_bytes()),
    })
    .map_err(|e| format!("stash request failed: {e}"))?;
    if resp.status != 200 {
        return Err(format!("stash answered HTTP {}", resp.status));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&resp.body).map_err(|e| format!("stash json: {e}"))?;
    if let Some(errors) = value.get("errors") {
        return Err(format!("stash graphql: {errors}"));
    }
    Ok(value)
}

fn scene_by_id(cfg: &Config, id: &str) -> Option<Scene> {
    let query = format!("{SCENE_FIELDS}\nquery($id: ID!) {{ findScene(id: $id) {{ ...S }} }}");
    match graphql(cfg, &query, serde_json::json!({ "id": id })) {
        Ok(v) => v
            .pointer("/data/findScene")
            .filter(|n| !n.is_null())
            .and_then(|n| serde_json::from_value(n.clone()).ok()),
        Err(e) => {
            host::log(LogLevel::Warn, &format!("stash: findScene({id}): {e}"));
            None
        }
    }
}

fn scenes_by_path(cfg: &Config, path: &str) -> Vec<Scene> {
    let query = format!(
        "{SCENE_FIELDS}\nquery($p: String!) {{ findScenes(scene_filter: {{ path: {{ value: $p, modifier: EQUALS }} }}) {{ scenes {{ ...S }} }} }}"
    );
    match graphql(cfg, &query, serde_json::json!({ "p": path })) {
        Ok(v) => v
            .pointer("/data/findScenes/scenes")
            .and_then(|n| serde_json::from_value(n.clone()).ok())
            .unwrap_or_default(),
        Err(e) => {
            host::log(LogLevel::Debug, &format!("stash: path lookup {path}: {e}"));
            Vec::new()
        }
    }
}

fn scenes_by_title(cfg: &Config, title: &str) -> Vec<Scene> {
    let query = format!(
        "{SCENE_FIELDS}\nquery($q: String!) {{ findScenes(filter: {{ q: $q, per_page: 5 }}) {{ scenes {{ ...S }} }} }}"
    );
    match graphql(cfg, &query, serde_json::json!({ "q": title })) {
        Ok(v) => v
            .pointer("/data/findScenes/scenes")
            .and_then(|n| serde_json::from_value(n.clone()).ok())
            .unwrap_or_default(),
        Err(e) => {
            host::log(LogLevel::Debug, &format!("stash: title lookup {title}: {e}"));
            Vec::new()
        }
    }
}

/// The scene behind one library item: by recorded provider id, then by exact
/// file path (Stash and the library mount the same absolute paths), then by
/// title — upstream `Movies.GetMetadata` in the same order, except that a
/// multi-row title search is treated as no match rather than guessing.
fn find_scene(cfg: &Config, item: &ItemSummary, known_id: Option<&str>) -> Option<Scene> {
    if let Some(id) = known_id {
        if let Some(scene) = scene_by_id(cfg, id) {
            return Some(scene);
        }
    }
    if cfg.use_file_path {
        if let Some(path) = item.path.as_deref().filter(|p| !p.is_empty()) {
            let mut found = scenes_by_path(cfg, path);
            if found.len() == 1 {
                return found.pop();
            }
        }
    }
    if !item.name.is_empty() {
        let mut found = scenes_by_title(cfg, &item.name);
        if found.len() == 1 {
            return found.pop();
        }
    }
    None
}

fn known_stash_id(provider_ids: &[(String, String)]) -> Option<String> {
    provider_ids
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(PLUGIN_NAME))
        .map(|(_, id)| id.clone())
}

// ─── mapping ────────────────────────────────────────────────────────────────

fn year_of(date: &str) -> Option<i32> {
    date.get(..4).and_then(|y| y.parse::<i32>().ok())
}

fn scene_to_metadata(scene: &Scene, cfg: &Config) -> MetadataResult {
    let tag_names: Vec<String> = scene
        .tags
        .iter()
        .filter_map(|t| t.name.clone())
        .filter(|n| !n.is_empty())
        .collect();

    let mut studios = Vec::new();
    if let Some(studio) = &scene.studio {
        if let Some(parent) = &studio.parent_studio {
            studios.extend(parent.name.clone().filter(|n| !n.is_empty()));
        }
        studios.extend(studio.name.clone().filter(|n| !n.is_empty()));
    }

    let (genres, tags) = match cfg.tag_style {
        TagStyle::Genre => (tag_names, Vec::new()),
        TagStyle::Tag => (Vec::new(), tag_names),
        TagStyle::Disabled => (Vec::new(), Vec::new()),
    };

    MetadataResult {
        overview: scene.details.clone().filter(|d| !d.is_empty()),
        production_year: scene.date.as_deref().and_then(year_of),
        // Stash rates 0–100; Jellyfin's scale is 0–10 (upstream /20).
        community_rating: scene
            .rating100
            .filter(|r| *r > 0)
            .map(|r| (r.min(100) as f64) / 20.0),
        genres,
        provider_ids: vec![(PLUGIN_NAME.to_owned(), scene.id.clone())],
        tagline: None,
        studios,
        tags,
        official_rating: Some("XXX".to_owned()),
        end_date: None,
    }
}

/// The host downloads a candidate URL itself and cannot carry a header, and
/// Stash answers an unauthenticated `/scene/<id>/screenshot` with `302 -> /login`.
/// So the candidate authenticates in the query string (`?apikey=` → 200
/// image/jpeg) and is rebuilt against the configured endpoint, because
/// `paths.screenshot` carries Stash's own host (`127.0.0.1`).
fn scene_images(scene: &Scene, cfg: &Config) -> Vec<ImageCandidate> {
    let mut url = format!(
        "{}/scene/{}/screenshot",
        cfg.endpoint.trim_end_matches('/'),
        scene.id
    );
    if !cfg.api_key.is_empty() {
        url.push_str("?apikey=");
        url.push_str(&percent_encode(&cfg.api_key));
    }
    vec![
        ImageCandidate {
            kind: "Primary".to_owned(),
            url: url.clone(),
            width: None,
            height: None,
            language: None,
        },
        ImageCandidate {
            kind: "Backdrop".to_owned(),
            url,
            width: None,
            height: None,
            language: None,
        },
    ]
}

// ─── settings page ──────────────────────────────────────────────────────────

fn config_page_html() -> String {
    let page = r#"<div id="stashConfigPage" data-role="page" class="page type-interior pluginConfigurationPage">
  <div data-role="content"><div class="content-primary">
    <form class="stashConfigForm">
      <h1>Stash</h1>
      <div class="inputContainer">
        <label class="inputLabel" for="stashEndpoint">Stash endpoint</label>
        <input is="emby-input" id="stashEndpoint" type="text" />
        <div class="fieldDescription">Base URL of your Stash server, e.g. <code>http://stash:9999</code>.</div>
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashApiKey">API key</label>
        <input is="emby-input" id="stashApiKey" type="password" />
        <div class="fieldDescription">Stash &rarr; Settings &rarr; Security &rarr; API Key.</div>
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashTagStyle">Tag style</label>
        <select is="emby-select" id="stashTagStyle" class="emby-select-withcolor emby-select">
          <option value="Genre">Genre</option>
          <option value="Tag">Tag</option>
          <option value="Disabled">Disabled</option>
        </select>
        <div class="fieldDescription">Where Stash tags land on the item.</div>
      </div>
      <div class="checkboxContainer">
        <label>
          <input is="emby-checkbox" type="checkbox" id="stashAddDisambiguation" />
          <span>Append performer disambiguation to the name</span>
        </label>
      </div>
      <div class="checkboxContainer">
        <label>
          <input is="emby-checkbox" type="checkbox" id="stashUseFilePath" />
          <span>Match scenes by file path (recommended)</span>
        </label>
      </div>
      <h2>Collections &amp; playlists</h2>
      <div class="inputContainer">
        <label class="inputLabel" for="stashFerrofinUrl">Ferrofin URL (from inside the container)</label>
        <input is="emby-input" id="stashFerrofinUrl" type="text" />
        <div class="fieldDescription">Collections and playlists are written through this server's own API.</div>
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashFerrofinApiKey">Admin API key</label>
        <input is="emby-input" id="stashFerrofinApiKey" type="password" />
        <div class="fieldDescription">Dashboard &rarr; API Keys. Required for both kinds: the plugin contract has no playlist write.</div>
      </div>
      <div class="checkboxContainer">
        <label><input is="emby-checkbox" type="checkbox" id="stashBuildCollections" /><span>Build tag collections</span></label>
      </div>
      <div class="checkboxContainer">
        <label><input is="emby-checkbox" type="checkbox" id="stashBuildPlaylists" /><span>Build tag playlists</span></label>
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashMinColl">Minimum items per collection</label>
        <input is="emby-input" id="stashMinColl" type="number" min="1" />
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashLimit">Containers per run</label>
        <input is="emby-input" id="stashLimit" type="number" min="1" />
        <div class="fieldDescription">A run must finish inside one 30 s plugin call; re-runs skip completed containers, so raise or lower this to resume in bigger or smaller steps.</div>
      </div>
      <div class="inputContainer">
        <label class="inputLabel" for="stashMinPl">Minimum items per playlist</label>
        <input is="emby-input" id="stashMinPl" type="number" min="1" />
      </div>
      <button is="emby-button" type="submit" class="raised button-submit block"><span>Save</span></button>
      <button is="emby-button" type="button" id="stashTest" class="raised button-alt block"><span>Test connection</span></button>
      <div id="stashTestResult" class="fieldDescription"></div>
    </form>
  </div></div>
  <script type="text/javascript">
  (function () {
    var pluginId = '__PLUGIN_ID__';
    var page = document.querySelector('#stashConfigPage');
    function fill(config) {
      page.querySelector('#stashEndpoint').value = config.StashEndpoint || '';
      page.querySelector('#stashApiKey').value = config.StashAPIKey || '';
      page.querySelector('#stashTagStyle').value = config.TagStyle || 'Genre';
      page.querySelector('#stashAddDisambiguation').checked = !!config.AddDisambiguation;
      page.querySelector('#stashUseFilePath').checked = !!config.UseFilePath;
      page.querySelector('#stashFerrofinUrl').value = config.FerrofinUrl || '';
      page.querySelector('#stashFerrofinApiKey').value = config.FerrofinApiKey || '';
      page.querySelector('#stashBuildCollections').checked = config.BuildCollections !== false;
      page.querySelector('#stashBuildPlaylists').checked = config.BuildPlaylists !== false;
      page.querySelector('#stashMinColl').value = config.MinCountCollections || 3;
      page.querySelector('#stashMinPl').value = config.MinCountPlaylists || 5;
      page.querySelector('#stashLimit').value = config.LimitContainers || 40;
    }
    page.addEventListener('pageshow', function () {
      Dashboard.showLoadingMsg();
      ApiClient.getPluginConfiguration(pluginId).then(function (config) {
        fill(config);
        Dashboard.hideLoadingMsg();
      }).catch(Dashboard.processErrorResponse);
    });
    page.querySelector('.stashConfigForm').addEventListener('submit', function (e) {
      e.preventDefault();
      Dashboard.showLoadingMsg();
      ApiClient.getPluginConfiguration(pluginId).then(function (config) {
        config.StashEndpoint = page.querySelector('#stashEndpoint').value;
        config.StashAPIKey = page.querySelector('#stashApiKey').value;
        config.TagStyle = page.querySelector('#stashTagStyle').value;
        config.AddDisambiguation = page.querySelector('#stashAddDisambiguation').checked;
        config.UseFilePath = page.querySelector('#stashUseFilePath').checked;
        config.FerrofinUrl = page.querySelector('#stashFerrofinUrl').value;
        config.FerrofinApiKey = page.querySelector('#stashFerrofinApiKey').value;
        config.BuildCollections = page.querySelector('#stashBuildCollections').checked;
        config.BuildPlaylists = page.querySelector('#stashBuildPlaylists').checked;
        config.MinCountCollections = parseInt(page.querySelector('#stashMinColl').value, 10) || 3;
        config.MinCountPlaylists = parseInt(page.querySelector('#stashMinPl').value, 10) || 5;
        config.LimitContainers = parseInt(page.querySelector('#stashLimit').value, 10) || 40;
        ApiClient.updatePluginConfiguration(pluginId, config).then(
          Dashboard.processPluginConfigurationUpdateResult
        ).catch(Dashboard.processErrorResponse);
      }).catch(Dashboard.processErrorResponse);
      return false;
    });
    page.querySelector('#stashTest').addEventListener('click', function () {
      var out = page.querySelector('#stashTestResult');
      out.textContent = 'Testing...';
      ApiClient.ajax({
        type: 'POST',
        url: ApiClient.getUrl('Plugins/' + pluginId + '/web/test'),
        dataType: 'json'
      }).then(function (r) {
        out.textContent = r.ok ? ('OK - ' + JSON.stringify(r.stash)) : ('Failed - ' + r.error);
      }).catch(function () { out.textContent = 'Request failed (save the endpoint first).'; });
    });
  })();
  </script>
</div>"#;
    page.replace("__PLUGIN_ID__", PLUGIN_ID)
}

/// `%XX` encoding for the API key in an image URL (RFC 3986 unreserved set kept).
fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `%XX` and `+` decoding for the diagnostic route's query string.
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ─── containers: Stash tags → collections / playlists ───────────────────────
// The same job s2p's `jfcollections` does, run from the plugin. It cannot use
// the contract's own `create-collection` alone for two reasons: that capability
// only ever touches collections THIS plugin created (so pre-existing ones would
// duplicate), and the contract has no playlist write at all — a playlist needs
// an owning user id and the API is the only door. So both kinds go through the
// server's own HTTP API, exactly like s2p did, and therefore need an admin key.

/// A whole group in one query string answers 414 URI Too Long (788 ids did), so
/// every append is chunked.
const CHUNK: usize = 100;
/// Jellyfin truncates a container name at 100 characters.
const MAX_NAME: usize = 100;

/// One call against this server's own API (loopback, so it needs the plugin's
/// private-network grant).
fn jf_call(cfg: &Config, method: &str, path: &str) -> Result<serde_json::Value, String> {
    jf_call_body(cfg, method, path, None)
}

fn jf_call_body(
    cfg: &Config,
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let url = format!("{}{}", cfg.ferrofin_url.trim_end_matches('/'), path);
    let resp = host::http_fetch(&HttpRequest {
        method: method.to_owned(),
        url,
        headers: vec![
            ("X-Emby-Token".to_owned(), cfg.ferrofin_api_key.trim().to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
        ],
        body: match (method, body) {
            ("POST", Some(value)) => Some(value.to_string().into_bytes()),
            ("POST", None) => Some(b"{}".to_vec()),
            _ => None,
        },
    })
    .map_err(|e| format!("{method} {path}: {e}"))?;
    if !(200..300).contains(&resp.status) {
        let body = String::from_utf8_lossy(&resp.body[..resp.body.len().min(200)]).to_string();
        return Err(format!("{method} {path}: HTTP {} {body}", resp.status));
    }
    Ok(serde_json::from_slice(&resp.body).unwrap_or(serde_json::Value::Null))
}

fn item_type(kind: &str) -> &'static str {
    if kind == "collections" {
        "BoxSet"
    } else {
        "Playlist"
    }
}

/// The admin user (playlist owner) and the containers already on the server,
/// keyed by lowercased name — matching by name is what keeps a re-run a no-op.
fn admin_and_existing(
    cfg: &Config,
    kind: &str,
) -> Result<(String, std::collections::HashMap<String, String>), String> {
    let users = jf_call(cfg, "GET", "/Users")?;
    let admin = users
        .as_array()
        .and_then(|a| {
            a.iter().find(|u| {
                u.pointer("/Policy/IsAdministrator")
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false)
            })
        })
        .and_then(|u| u.pointer("/Id").and_then(|i| i.as_str()).map(str::to_owned))
        .ok_or("no administrator user on the server")?;

    let body = jf_call(
        cfg,
        "GET",
        &format!("/Items?IncludeItemTypes={}&Recursive=true", item_type(kind)),
    )?;
    let mut existing = std::collections::HashMap::new();
    for item in body.pointer("/Items").and_then(|i| i.as_array()).into_iter().flatten() {
        if let (Some(name), Some(id)) = (
            item.pointer("/Name").and_then(|n| n.as_str()),
            item.pointer("/Id").and_then(|i| i.as_str()),
        ) {
            existing.insert(name.to_lowercase(), id.to_owned());
        }
    }
    Ok((admin, existing))
}

/// Current members of one container. A collection's children answer on
/// `ParentId`; a playlist has its own route and needs the owner id.
fn container_members(
    cfg: &Config,
    kind: &str,
    id: &str,
    user: &str,
) -> Result<std::collections::HashSet<String>, String> {
    let path = if kind == "collections" {
        format!("/Items?ParentId={id}&Recursive=true")
    } else {
        format!("/Playlists/{id}/Items?userId={user}&Limit=5000")
    };
    let body = jf_call(cfg, "GET", &path)?;
    Ok(body
        .pointer("/Items")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|i| i.pointer("/Id").and_then(|v| v.as_str()).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

fn container_create(cfg: &Config, kind: &str, name: &str, user: &str) -> Result<String, String> {
    let body = if kind == "collections" {
        // POST /Collections is query-param based: create empty, append afterwards.
        jf_call(cfg, "POST", &format!("/Collections?name={}", percent_encode(name)))?
    } else {
        // POST /Playlists wants a JSON body, and AddItemToPlaylist throws on an
        // empty Guid, so the owning user is mandatory.
        jf_call_body(
            cfg,
            "POST",
            "/Playlists",
            Some(serde_json::json!({
                "Name": name,
                "UserId": user,
                "MediaType": "Video",
            })),
        )?
    };
    body.pointer("/Id")
        .and_then(|i| i.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("create `{name}` returned no id"))
}

fn container_append(
    cfg: &Config,
    kind: &str,
    id: &str,
    ids: &[String],
    user: &str,
) -> Result<(), String> {
    for chunk in ids.chunks(CHUNK) {
        let mut query = format!("ids={}", chunk.join(","));
        if kind == "playlists" {
            query.push_str(&format!("&userId={user}"));
        }
        let path = if kind == "collections" {
            format!("/Collections/{id}/Items?{query}")
        } else {
            format!("/Playlists/{id}/Items?{query}")
        };
        jf_call(cfg, "POST", &path)?;
    }
    Ok(())
}

/// Stash tags carrying at least `min` scenes, biggest first.
fn stash_tags(cfg: &Config, min: u32) -> Result<Vec<(String, u32)>, String> {
    let query = r#"query($n: Int!) {
        findTags(filter: { per_page: $n, sort: "scenes_count", direction: DESC }) {
            tags { name scene_count }
        }
    }"#;
    let value = graphql(cfg, query, serde_json::json!({ "n": 500 }))?;
    Ok(value
        .pointer("/data/findTags/tags")
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    Some((
                        t.pointer("/name")?.as_str()?.to_owned(),
                        t.pointer("/scene_count")?.as_u64()? as u32,
                    ))
                })
                .filter(|(_, count)| *count >= min)
                .collect()
        })
        .unwrap_or_default())
}

/// Create-or-extend one container: match by name, append only what it misses.
fn ensure_container(
    cfg: &Config,
    kind: &str,
    name: &str,
    ids: &[String],
    existing: &std::collections::HashMap<String, String>,
    user: &str,
    made: &mut u32,
    failed: &mut u32,
) {
    let short: String = name.chars().take(MAX_NAME).collect();
    let write = match existing.get(&short.to_lowercase()) {
        Some(id) => {
            let have = container_members(cfg, kind, id, user).unwrap_or_default();
            let add: Vec<String> = ids.iter().filter(|i| !have.contains(*i)).cloned().collect();
            if add.is_empty() {
                return; // already complete
            }
            container_append(cfg, kind, id, &add, user)
        }
        None => match container_create(cfg, kind, &short, user) {
            Ok(id) => container_append(cfg, kind, &id, ids, user),
            Err(e) => Err(e),
        },
    };
    match write {
        Ok(()) => *made += 1,
        Err(e) => {
            *failed += 1;
            host::log(LogLevel::Warn, &format!("stash: {kind} `{short}`: {e}"));
        }
    }
}

/// Build/extend tag collections and playlists, as s2p's jfcollections did:
/// group by Stash tag, drop groups under the threshold, match an existing
/// container by name, append only what it is missing — so a re-run is a no-op.
///
/// Work is bounded by `LimitContainers` TAGS EXAMINED per run (one library
/// query each, both kinds served from it), and a cursor in plugin state makes
/// successive runs continue where the last stopped. Without both, a full pass
/// over 500 tags blows the 30 s plugin-call budget and traps with
/// "wasm trap: interrupt".
fn build_containers(cfg: &Config) -> Result<(), String> {
    if cfg.tag_style != TagStyle::Genre {
        return Err("container building needs TagStyle = Genre: item queries filter Genres, not Tags".to_owned());
    }
    if cfg.ferrofin_api_key.trim().is_empty() {
        return Err("FerrofinApiKey is not set — collections and playlists are written through the server API".to_owned());
    }
    if !cfg.build_collections && !cfg.build_playlists {
        return Ok(());
    }

    let min_c = cfg.min_count_collections.max(1);
    let min_p = cfg.min_count_playlists.max(1);
    let tags = stash_tags(cfg, min_c.min(min_p))?;
    if tags.is_empty() {
        host::log(LogLevel::Info, "stash: no Stash tags above the threshold");
        return Ok(());
    }

    let collections = if cfg.build_collections {
        Some(admin_and_existing(cfg, "collections")?)
    } else {
        None
    };
    let playlists = if cfg.build_playlists {
        Some(admin_and_existing(cfg, "playlists")?)
    } else {
        None
    };

    let limit = cfg.limit_containers.max(1) as usize;
    let cursor: usize = host::get_state("containers:cursor")
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
        % tags.len();
    let start = cursor;

    let mut made = 0u32;
    let mut failed = 0u32;
    let mut examined = 0usize;

    for step in 0..tags.len() {
        if examined >= limit {
            break;
        }
        let (name, scene_count) = &tags[(start + step) % tags.len()];
        examined += 1;

        let ids: Vec<String> = match host::query_items(&ItemQuery {
            kinds: vec!["Movie".to_owned(), "Video".to_owned()],
            parent_id: None,
            search_term: None,
            limit: Some(1000),
            user_id: None,
            is_played: None,
            is_favorite: None,
            is_resumable: None,
            genres: vec![name.clone()],
            sort_by: None,
            sort_descending: false,
            ids: Vec::new(),
        }) {
            Ok(items) => items.into_iter().map(|i| i.id).collect(),
            Err(e) => {
                failed += 1;
                host::log(LogLevel::Warn, &format!("stash: query `{name}`: {e}"));
                continue;
            }
        };
        if ids.is_empty() {
            continue; // the tag is in Stash but not (yet) in this library
        }

        if let Some((user, existing)) = &collections {
            if *scene_count >= min_c && ids.len() as u32 >= min_c {
                ensure_container(cfg, "collections", name, &ids, existing, user, &mut made, &mut failed);
            }
        }
        if let Some((user, existing)) = &playlists {
            if *scene_count >= min_p && ids.len() as u32 >= min_p {
                ensure_container(cfg, "playlists", name, &ids, existing, user, &mut made, &mut failed);
            }
        }
    }

    let next = (start + examined) % tags.len();
    let cursor_bytes = next.to_string().into_bytes();
    let _ = host::set_state("containers:cursor", Some(cursor_bytes.as_slice()));
    host::log(
        LogLevel::Info,
        &format!(
            "stash: containers - {made} created/extended, {failed} failed, {examined} tags examined \
             ({} of {}; run again to continue)",
            next, tags.len()
        ),
    );
    if made == 0 && failed > 0 {
        return Err(format!("{failed} container writes failed"));
    }
    Ok(())
}

// ─── plugin ─────────────────────────────────────────────────────────────────

struct StashPlugin;

impl Guest for StashPlugin {
    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            id: PLUGIN_ID.to_owned(),
            name: PLUGIN_NAME.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            description: env!("FERROFIN_PLUGIN_DESCRIPTION").to_owned(),
        }
    }

    fn default_config() -> String {
        serde_json::json!({
            "StashEndpoint": "http://stash:9999",
            "StashAPIKey": "",
            "TagStyle": "Genre",
            "AddDisambiguation": false,
            "UseFilePath": true,
            "FerrofinUrl": "http://127.0.0.1:8096",
            "FerrofinApiKey": "",
            "BuildCollections": true,
            "BuildPlaylists": true,
            "MinCountCollections": 3,
            "MinCountPlaylists": 5,
            "LimitContainers": 40,
        })
        .to_string()
    }

    fn config_pages() -> Vec<ConfigPage> {
        vec![ConfigPage {
            name: "stash-config".to_owned(),
            content: config_page_html().into_bytes(),
            enable_in_main_menu: false,
        }]
    }

    /// Single-sourced from `egress` in Cargo.toml, enforced by the server.
    fn declared_egress() -> Vec<String> {
        env!("FERROFIN_PLUGIN_EGRESS")
            .split(',')
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn web_transforms() -> Vec<WebTransform> {
        Vec::new()
    }

    fn provider_info() -> Option<ProviderDescriptor> {
        Some(ProviderDescriptor {
            name: PLUGIN_NAME.to_owned(),
            supported_kinds: vec!["Movie".to_owned(), "Video".to_owned()],
        })
    }

    fn metadata_lookup(
        item: ItemSummary,
        provider_ids: Vec<(String, String)>,
    ) -> Result<Option<MetadataResult>, String> {
        let cfg = config();
        if cfg.endpoint.trim().is_empty() {
            return Ok(None);
        }
        let known = known_stash_id(&provider_ids);
        let Some(scene) = find_scene(&cfg, &item, known.as_deref()) else {
            host::log(
                LogLevel::Debug,
                &format!("stash: no scene for `{}`", item.name),
            );
            return Ok(None);
        };
        host::log(
            LogLevel::Info,
            &format!(
                "stash: scene {} (`{}`) matched `{}`",
                scene.id,
                scene.title.as_deref().unwrap_or("-"),
                item.name
            ),
        );
        Ok(Some(scene_to_metadata(&scene, &cfg)))
    }

    fn remote_images(item: ItemSummary) -> Result<Vec<ImageCandidate>, String> {
        let cfg = config();
        if cfg.endpoint.trim().is_empty() {
            return Ok(Vec::new());
        }
        Ok(find_scene(&cfg, &item, None)
            .map(|s| scene_images(&s, &cfg))
            .unwrap_or_default())
    }

    fn scan_targets() -> Vec<String> {
        Vec::new()
    }

    fn scan_media(_item: ItemSummary) -> Result<(), String> {
        Ok(())
    }

    fn tasks() -> Vec<TaskDescriptor> {
        vec![TaskDescriptor {
            id: "containers".to_owned(),
            name: "Build collections and playlists".to_owned(),
            description: "Groups this library by Stash tag into collections and playlists \
                          (the same job s2p's jfcollections does). Matches an existing \
                          container by name and appends only what it is missing, so a re-run \
                          is a no-op. Studios are not available: item queries cannot filter them."
                .to_owned(),
            category: PLUGIN_NAME.to_owned(),
        }]
    }

    fn run_task(task_id: String) -> Result<(), String> {
        match task_id.as_str() {
            "containers" => build_containers(&config()),
            other => Err(format!("unknown task `{other}`")),
        }
    }

    fn on_event(_event_name: String, _event_json: String) {}

    fn handle_request(request: PluginRequest) -> PluginResponse {
        let json = |status: u16, body: String| PluginResponse {
            status,
            headers: vec![("content-type".to_owned(), "application/json".to_owned())],
            body: body.into_bytes(),
        };
        match request.path.trim_end_matches('/') {
            "/test" => {
                if !request.is_admin {
                    return json(403, r#"{"ok":false,"error":"admin only"}"#.to_owned());
                }
                let cfg = config();
                match graphql(
                    &cfg,
                    "query { version { version } systemStatus { status } }",
                    serde_json::json!({}),
                ) {
                    Ok(v) => json(
                        200,
                        serde_json::json!({
                            "ok": true,
                            "endpoint": cfg.endpoint,
                            "stash": v.get("data").cloned().unwrap_or_default(),
                        })
                        .to_string(),
                    ),
                    Err(e) => json(
                        502,
                        serde_json::json!({ "ok": false, "error": e }).to_string(),
                    ),
                }
            }
            // Diagnostics: run the exact mapping `metadata_lookup` would
            // submit, without needing a library scan. `?path=` or `?title=`.
            "/lookup" => {
                if !request.is_admin {
                    return json(403, r#"{"ok":false,"error":"admin only"}"#.to_owned());
                }
                let cfg = config();
                let want = |key: &str| -> Option<String> {
                    request
                        .query
                        .split('&')
                        .filter_map(|kv| kv.split_once('='))
                        .find(|(k, _)| *k == key)
                        .map(|(_, v)| percent_decode(v))
                };
                let path = want("path");
                let title = want("title");
                let item = ItemSummary {
                    id: String::new(),
                    name: title.clone().unwrap_or_default(),
                    kind: "Movie".to_owned(),
                    path: path.clone(),
                    parent_id: None,
                    run_time_ticks: None,
                    genres: Vec::new(),
                    premiere_date: None,
                    date_created: None,
                    community_rating: None,
                    production_year: None,
                    is_folder: false,
                    played: None,
                    is_favorite: None,
                    playback_position_ticks: None,
                };
                match find_scene(&cfg, &item, None) {
                    Some(scene) => {
                        // MetadataResult is a host type without Serialize;
                        // project it by hand for the diagnostic body.
                        let m = scene_to_metadata(&scene, &cfg);
                        json(
                            200,
                            serde_json::json!({
                                "ok": true,
                                "scene": scene.id,
                                "title": scene.title,
                                "date": scene.date,
                                "performers": scene.performers.len(),
                                "image": scene_images(&scene, &cfg).first().map(|c| c.url.clone()),
                                "metadata": {
                                    "overview": m.overview,
                                    "production_year": m.production_year,
                                    "community_rating": m.community_rating,
                                    "genres": m.genres,
                                    "tags": m.tags,
                                    "studios": m.studios,
                                    "official_rating": m.official_rating,
                                    "provider_ids": m.provider_ids,
                                },
                            })
                            .to_string(),
                        )
                    }
                    None => json(
                        404,
                        serde_json::json!({ "ok": false, "error": "no scene matched" }).to_string(),
                    ),
                }
            }
            _ => json(404, r#"{"ok":false,"error":"not found"}"#.to_owned()),
        }
    }
}

// Wires the plugin up as the component's exports. Keep this as the last line.
bindings::export!(StashPlugin with_types_in bindings);