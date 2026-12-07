use crate::config::{normalize_path, path_is_within, Config};
use crate::db::{self, ReadPool};
use crate::events::{Hub, ServerEvent};
use crate::monitor::{Monitor, Snapshot};
use crate::search::{self, SearchIndex};
use crate::sync::Cmd;
use crate::text;
use crate::thumbs::{Thumbs, SIZES};
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crossbeam_channel::Sender;
use futures_util::stream::Stream;
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

#[derive(Clone)]
pub struct AppState {
    pub db: ReadPool,
    pub search: Arc<SearchIndex>,
    pub thumbs: Thumbs,
    pub hub: Hub,
    pub monitor: Monitor,
    pub sync: Sender<Cmd>,
    pub cfg: Arc<Config>,
    pub auth: crate::auth::Auth,
    pub shutdown: tokio::sync::watch::Receiver<bool>,
}

pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not found".into())
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

/// Run blocking DB/index work off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(ApiError::from)
}

pub fn router(state: AppState) -> Router {
    // Everything except /api/auth needs an unlocked session.
    let protected = Router::new()
        .route("/roots", get(list_roots).post(add_root))
        .route("/roots/rescan-all", post(rescan_all))
        .route("/roots/{id}", axum::routing::delete(remove_root))
        .route("/roots/{id}/rescan", post(rescan_root))
        .route("/entries/{id}", get(get_entry))
        .route("/entries/{id}/children", get(get_children))
        .route("/entries/{id}/info", get(get_info))
        .route("/lookup", get(lookup))
        .route("/search", get(search_handler))
        .route("/thumb/{id}", get(thumb))
        .route("/file/{id}", get(file_stream))
        .route("/events", get(events))
        .route("/status", get(status))
        .route("/monitor", get(monitor))
        .route_layer(middleware::from_fn_with_state(state.clone(), crate::auth::require_auth));
    let api = protected.nest("/auth", crate::auth::routes());

    Router::new()
        .nest("/api", api)
        .fallback(static_handler)
        .layer(middleware::from_fn_with_state(state.clone(), local_only))
        .layer(
            tower_http::compression::CompressionLayer::new()
                .compress_when(tower_http::compression::predicate::SizeAbove::new(1024)
                    .and(tower_http::compression::predicate::NotForContentType::new("image/webp"))
                    // Streamed media is served in byte ranges: never re-encode it.
                    .and(tower_http::compression::predicate::NotForContentType::const_new("video/"))
                    .and(tower_http::compression::predicate::NotForContentType::const_new("audio/"))
                    .and(tower_http::compression::predicate::NotForContentType::const_new("text/event-stream"))),
        )
        .with_state(state)
}

use tower_http::compression::Predicate;

/// Reject requests whose Host is not loopback (DNS-rebinding protection).
async fn local_only(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let name = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let ok = matches!(name, "localhost" | "127.0.0.1" | "[::1]")
        || host == st.cfg.bind;
    if !ok {
        return (StatusCode::FORBIDDEN, "local access only").into_response();
    }
    next.run(req).await
}

// ---------------- roots ----------------

#[derive(Serialize)]
struct RootOut {
    id: i64,
    path: String,
    entry_id: Option<i64>,
    last_scan: Option<i64>,
    scanning: bool,
    count: u64,
    online: bool,
    /// Live changes were lost; a manual rescan is needed.
    stale: bool,
}

async fn list_roots(State(st): State<AppState>) -> ApiResult<Json<Vec<RootOut>>> {
    let roots = blocking({
        let db = st.db.clone();
        move || db.with(|c| db::roots(c))
    })
    .await?;
    let scans = st.hub.scans.lock().clone();
    Ok(Json(
        roots
            .into_iter()
            .map(|r| {
                let s = scans.get(&r.id).cloned().unwrap_or_default();
                RootOut {
                    online: std::path::Path::new(&r.path).is_dir(),
                    id: r.id,
                    path: r.path,
                    entry_id: r.entry_id,
                    last_scan: r.last_scan,
                    scanning: s.scanning,
                    count: s.scanned,
                    stale: s.stale,
                }
            })
            .collect(),
    ))
}

#[derive(Deserialize)]
struct AddRoot {
    path: String,
}

async fn add_root(State(st): State<AppState>, Json(body): Json<AddRoot>) -> ApiResult<Json<db::Root>> {
    let raw = body.path.trim().trim_matches('"').to_string();
    if raw.is_empty() {
        return Err(bad_request("path is required"));
    }
    let path = normalize_path(std::path::Path::new(&raw)).map_err(|e| bad_request(format!("{e:#}")))?;
    if !std::path::Path::new(&path).is_dir() {
        return Err(bad_request("not a folder"));
    }
    let data_dir = st.cfg.data_dir().to_string_lossy().to_string();
    if path_is_within(&data_dir, &path) {
        tracing::info!("note: data dir {data_dir} lies inside new root; it is excluded from indexing");
    }
    let db = st.db.clone();
    let root = blocking(move || {
        db.with(|c| {
            for r in db::roots(c)? {
                if path_is_within(&path, &r.path) || path_is_within(&r.path, &path) {
                    anyhow::bail!("overlaps existing root {}", r.path);
                }
            }
            let id = db::insert_root(c, &path)?;
            Ok(db::roots(c)?.into_iter().find(|r| r.id == id).expect("just inserted"))
        })
    })
    .await
    .map_err(|e| bad_request(e.1))?;
    // Adding a folder is an explicit request, so it is scanned right away.
    let _ = st.sync.send(Cmd::StartRoot { id: root.id, scan: true });
    st.hub.send(ServerEvent::RootsChanged);
    Ok(Json(root))
}

async fn remove_root(State(st): State<AppState>, Path(id): Path<i64>) -> StatusCode {
    let _ = st.sync.send(Cmd::RemoveRoot(id));
    StatusCode::ACCEPTED
}

async fn rescan_root(State(st): State<AppState>, Path(id): Path<i64>) -> StatusCode {
    let _ = st.sync.send(Cmd::Rescan(id));
    StatusCode::ACCEPTED
}

async fn rescan_all(State(st): State<AppState>) -> ApiResult<StatusCode> {
    let db = st.db.clone();
    for r in blocking(move || db.with(|c| db::roots(c))).await? {
        let _ = st.sync.send(Cmd::Rescan(r.id));
    }
    Ok(StatusCode::ACCEPTED)
}

// ---------------- entries ----------------

#[derive(Serialize)]
struct EntryOut {
    entry: db::Entry,
    ancestors: Vec<db::Entry>,
}

async fn get_entry(State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<EntryOut>> {
    let db = st.db.clone();
    let r = blocking(move || {
        db.with(|c| {
            Ok(match db::get(c, id)? {
                Some(entry) => Some(EntryOut { ancestors: db::ancestors(c, id)?, entry }),
                None => None,
            })
        })
    })
    .await?;
    r.map(Json).ok_or_else(not_found)
}

async fn get_children(State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<Vec<db::Child>>> {
    let db = st.db.clone();
    Ok(Json(blocking(move || db.with(|c| db::children(c, id))).await?))
}

/// Details for the status bar: recursive totals for a folder, media properties for a file.
#[derive(Serialize)]
struct InfoOut {
    id: i64,
    is_dir: bool,
    size: i64,
    mtime: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dirs: Option<u64>,
    #[serde(flatten)]
    media: crate::props::MediaProps,
}

async fn get_info(State(st): State<AppState>, Path(id): Path<i64>) -> ApiResult<Json<InfoOut>> {
    let db = st.db.clone();
    let r = blocking(move || {
        let Some(e) = db.with(|c| db::get(c, id))? else { return Ok(None) };
        let mut out = InfoOut {
            id,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
            files: None,
            dirs: None,
            media: Default::default(),
        };
        if e.is_dir {
            let (files, dirs, size) = db.with(|c| db::subtree_stats(c, &e.path))?;
            out.files = Some(files);
            out.dirs = Some(dirs);
            out.size = size;
        } else {
            out.media = crate::props::read(&e.path);
        }
        Ok(Some(out))
    })
    .await?;
    r.map(Json).ok_or_else(not_found)
}

#[derive(Deserialize)]
struct LookupQ {
    path: String,
}

async fn lookup(State(st): State<AppState>, Query(q): Query<LookupQ>) -> ApiResult<Json<db::Entry>> {
    let raw = q.path.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_string();
    let p = normalize_path(std::path::Path::new(&raw)).unwrap_or(raw);
    let db = st.db.clone();
    blocking(move || db.with(|c| db::get_by_path(c, &p)))
        .await?
        .map(Json)
        .ok_or_else(not_found)
}

// ---------------- search ----------------

#[derive(Deserialize)]
struct SearchQ {
    q: String,
    limit: Option<usize>,
    root: Option<i64>,
}

#[derive(Serialize)]
struct SearchHit {
    #[serde(flatten)]
    entry: db::Entry,
    parent_path: String,
    hl: Vec<[usize; 2]>,
    score: f32,
}

#[derive(Serialize)]
struct SearchOut {
    took_ms: f64,
    total: usize,
    hits: Vec<SearchHit>,
}

async fn search_handler(State(st): State<AppState>, Query(q): Query<SearchQ>) -> ApiResult<Json<SearchOut>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let started = Instant::now();
    let idx = st.search.clone();
    let db = st.db.clone();
    let out = blocking(move || {
        let r = search::search(&idx, &q.q, q.root, limit)?;
        let ids: Vec<i64> = r.hits.iter().map(|h| h.id).collect();
        let entries = db.with(|c| db::get_many(c, &ids))?;
        let by_id: std::collections::HashMap<i64, db::Entry> =
            entries.into_iter().map(|e| (e.id, e)).collect();
        let hits = r
            .hits
            .iter()
            .filter_map(|h| {
                let e = by_id.get(&h.id)?.clone();
                let parent_path = std::path::Path::new(&e.path)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
                Some(SearchHit { hl: text::highlight(&e.name, &r.tokens), parent_path, score: h.score, entry: e })
            })
            .collect();
        Ok(SearchOut { took_ms: 0.0, total: r.total, hits })
    })
    .await?;
    Ok(Json(SearchOut { took_ms: started.elapsed().as_secs_f64() * 1000.0, ..out }))
}

// ---------------- thumbnails ----------------

#[derive(Deserialize)]
struct ThumbQ {
    s: Option<u32>,
}

async fn thumb(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<ThumbQ>,
    headers: HeaderMap,
) -> Response {
    let want = q.s.unwrap_or(96);
    let px = SIZES.iter().copied().find(|s| *s >= want).unwrap_or(SIZES[SIZES.len() - 1]);
    let db = st.db.clone();
    let entry = match blocking(move || db.with(|c| db::get(c, id))).await {
        Ok(Some(e)) if !e.is_dir => e,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let key = Thumbs::cache_key(&entry.path, entry.mtime, entry.size, px);
    let etag = format!("\"{key}\"");
    if headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    match st.thumbs.get(&entry.path, &key, px).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("image/webp")),
                // The URL carries the file version (?v=mtime), so it never goes stale.
                (header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable")),
                (header::ETAG, HeaderValue::from_str(&etag).unwrap()),
            ],
            bytes,
        )
            .into_response(),
        Err(e) if e.to_string() == "busy" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(e) => {
            tracing::debug!("thumbnail for {} failed: {e:#}", entry.path);
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

// ---------------- file contents (video player) ----------------

/// Stream an indexed file's bytes. `ServeFile` handles `Range` (seeking), conditional
/// requests and the content type. Only entries in the index can be reached, by id.
async fn file_stream(State(st): State<AppState>, Path(id): Path<i64>, req: Request) -> Response {
    let db = st.db.clone();
    let entry = match blocking(move || db.with(|c| db::get(c, id))).await {
        Ok(Some(e)) if !e.is_dir => e,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    match tower_http::services::ServeFile::new(&entry.path).try_call(req).await {
        Ok(res) => {
            let mut res = res.map(Body::new);
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
            res
        }
        Err(e) => {
            tracing::debug!("serving {} failed: {e:#}", entry.path);
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

// ---------------- events / status ----------------

async fn events(State(st): State<AppState>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = BroadcastStream::new(st.hub.tx.subscribe()).map(|m| {
        let data = match m {
            Ok(ev) => serde_json::to_string(&ev).unwrap_or_default(),
            // Missed events: tell the client to refetch everything.
            Err(_) => r#"{"type":"resync"}"#.to_string(),
        };
        Ok(Event::default().data(data))
    });
    // End the stream on shutdown, otherwise open tabs keep the server alive.
    let mut stop = st.shutdown.clone();
    let stream = futures_util::StreamExt::take_until(stream, async move {
        let _ = stop.wait_for(|v| *v).await;
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

#[derive(Serialize)]
struct StatusOut {
    entries: u64,
    index_docs: u64,
    scanning: bool,
}

async fn status(State(st): State<AppState>) -> ApiResult<Json<StatusOut>> {
    let db = st.db.clone();
    let entries = blocking(move || db.with(|c| db::count_entries(c))).await?;
    let scanning = st.hub.scans.lock().values().any(|s| s.scanning);
    Ok(Json(StatusOut { entries, index_docs: st.search.num_docs(), scanning }))
}

async fn monitor(State(st): State<AppState>) -> Json<Snapshot> {
    Json(st.monitor.snapshot())
}

// ---------------- static UI ----------------

#[derive(RustEmbed)]
#[folder = "../web/dist"]
#[allow_missing = true]
struct Assets;

async fn static_handler(uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (file, name) = match Assets::get(path).filter(|_| !path.is_empty()) {
        Some(f) => (f, path.to_string()),
        None => match Assets::get("index.html") {
            Some(f) => (f, "index.html".to_string()),
            None => {
                return (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    "<h1>Private Explorer</h1><p>UI not built. Run <code>npm --prefix web run build</code> and rebuild the server, or use the Vite dev server.</p>",
                )
                    .into_response()
            }
        },
    };
    let mime = mime_guess::from_path(&name).first_or_octet_stream();
    let cache = if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(file.data.into_owned()))
        .unwrap()
}
