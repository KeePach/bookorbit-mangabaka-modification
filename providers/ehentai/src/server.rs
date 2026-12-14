use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::ehentai::{Client, UpstreamError, MAX_GALLERIES_PER_CALL};
use crate::mapping::{map_gallery, BookMetadata, MapOptions, MAX_ID_LENGTH};
use crate::parse::{encode, gid_in_title, parse_provider_id, GalleryRef};
use crate::{Config, VERSION};

const DEFAULT_LIMIT: usize = 5;
/// BookOrbit waits 10 s by default and 30 s at most.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone)]
struct AppState {
    cfg: Arc<Config>,
    client: Arc<Client>,
}

pub fn routes(cfg: Arc<Config>, client: Arc<Client>) -> Router {
    Router::new()
        .route("/provider/info", get(info))
        .route("/search", get(search))
        .route("/book/{id}", get(lookup))
        .route("/open/{id}", get(open))
        .with_state(AppState { cfg, client })
}

async fn info(State(state): State<AppState>) -> Response {
    Json(json!({
        "name": "E-Hentai",
        "version": VERSION,
        "avatarUrl": "https://e-hentai.org/favicon.ico",
        "specVersion": "1",
        "authenticationRequired": state.cfg.auth_token.is_some(),
        "key": "ehentai",
        "mediaTypes": ["comic"],
        "lookup": true,
        "supportedFields": [
            "title", "cover", "authors", "publisher", "publishedYear", "language", "pageCount",
            "communityRating", "genres", "tags"
        ],
        "searchParams": ["limit"],
        "idMaxLength": MAX_ID_LENGTH,
        // An id is not a gallery address, so the template points at this provider's own
        // `/open/{id}`, which sends the browser on to the gallery. Only declared when `PUBLIC_URL`
        // says where a browser can reach this provider.
        "bookUrlTemplate": state
            .cfg
            .public_url
            .as_ref()
            .map(|base| format!("{base}/open/{{id}}")),
        "coverShape": "portrait",
        // E-Hentai's maroon, lightened so it reads on a dark page too.
        "color": "#b0444c",
        // A search is one to three search pages and one API call.
        "rateLimit": {
            "maxConcurrency": 1,
            "minIntervalMs": state.client.page_interval().as_millis() as u64,
        },
    }))
    .into_response()
}

async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Some(denied) = deny_unauthorized(&state, &headers) {
        return denied;
    }
    let param = |key: &str| q.get(key).map(|v| v.trim()).unwrap_or_default();
    let query = param("query");
    if query.is_empty() && param("isbn").is_empty() {
        return error(StatusCode::BAD_REQUEST, "query is required");
    }
    if query.is_empty() || param("mediaType") == "audiobook" {
        return Json(json!({ "matches": [] })).into_response();
    }
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .map_or(DEFAULT_LIMIT, |n| n.clamp(1, MAX_GALLERIES_PER_CALL));

    let found = tokio::time::timeout(REQUEST_TIMEOUT, find(&state, query, param("author"), limit))
        .await
        .unwrap_or_else(|_| Err(UpstreamError::Failed("timed out".into())));
    match found {
        Ok(matches) => Json(json!({ "matches": matches })).into_response(),
        Err(err) => upstream_error("search", err),
    }
}

/// The plugin's order, after a typed id: the gallery number in the title (when `SEARCH_GID` is
/// on), then the quoted title with the artist and the language, then without the artist.
async fn find(
    state: &AppState,
    query: &str,
    author: &str,
    limit: usize,
) -> Result<Vec<BookMetadata>, UpstreamError> {
    let mut refs = Vec::new();
    if let Some(gallery) = parse_provider_id(query) {
        refs.push(gallery);
    } else if let Some(gid) = bare_gid(query) {
        refs.extend(gallery_by_gid(state, gid).await?);
    }
    if refs.is_empty() && state.cfg.search_gid {
        if let Some(gid) = gid_in_title(query) {
            refs.extend(gallery_by_gid(state, gid).await?);
        }
    }
    if refs.is_empty() {
        let artist = search_artist(author);
        refs = state
            .client
            .search(&text_search(&state.cfg, query, artist.as_deref()))
            .await?;
        if refs.is_empty() && artist.is_some() {
            refs = state
                .client
                .search(&text_search(&state.cfg, query, None))
                .await?;
        }
    }
    let mut seen = HashSet::new();
    refs.retain(|gallery| seen.insert(gallery.gid));
    refs.truncate(limit);
    if refs.is_empty() {
        return Ok(Vec::new());
    }

    let galleries = state.client.galleries(&refs).await?;
    let options = map_options(&state.cfg);
    Ok(refs
        .iter()
        .filter_map(|gallery| galleries.get(&gallery.gid))
        .filter_map(|gallery| map_gallery(gallery, &options))
        .collect())
}

/// A query that is only a gallery number, as someone types it to find that gallery.
fn bare_gid(query: &str) -> Option<u64> {
    let digits = query.trim().trim_start_matches('#');
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// The gallery with this number, found with a `gid:` search (the token is not known yet).
/// Expunged galleries are shown, so a number still finds one.
async fn gallery_by_gid(state: &AppState, gid: u64) -> Result<Option<GalleryRef>, UpstreamError> {
    let found = state
        .client
        .search(&format!(
            "f_search={}&f_sh=on",
            encode(&format!("gid:{gid}"))
        ))
        .await?;
    Ok(found.into_iter().find(|gallery| gallery.gid == gid))
}

/// The plugin added the archive's `artist:` tag only when it was plain ASCII; BookOrbit's first
/// author stands in for it.
fn search_artist(author: &str) -> Option<String> {
    let artist = author
        .split([',', ';', '&'])
        .next()
        .unwrap_or_default()
        .trim();
    (!artist.is_empty() && artist.is_ascii() && !artist.contains('"'))
        .then(|| artist.to_lowercase())
}

/// The plugin's text search: default filters off for language, uploader and tags, the title in
/// quotes, then the artist and the forced language, and expunged galleries when asked for.
fn text_search(cfg: &Config, title: &str, artist: Option<&str>) -> String {
    let title = title.replace('"', " ");
    let mut terms = vec![encode(&format!("\"{}\"", title.trim()))];
    if let Some(artist) = artist {
        terms.push(encode(&format!("artist:\"{artist}\"")));
    }
    if !cfg.language.is_empty() {
        terms.push(encode(&format!("language:{}", cfg.language)));
    }
    let mut query = format!(
        "advsearch=1&f_sfu=on&f_sft=on&f_sfl=on&f_search={}",
        terms.join("+")
    );
    if cfg.expunged {
        query.push_str("&f_sh=on");
    }
    query
}

fn map_options(cfg: &Config) -> MapOptions<'_> {
    MapOptions {
        gallery_base: &cfg.gallery_base,
        original_title: cfg.original_title,
        additional_tags: cfg.additional_tags,
    }
}

async fn lookup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(denied) = deny_unauthorized(&state, &headers) {
        return denied;
    }
    let result = tokio::time::timeout(REQUEST_TIMEOUT, look_up(&state, &id))
        .await
        .unwrap_or_else(|_| Err(UpstreamError::Failed("timed out".into())));
    match result {
        Ok(book) => Json(book).into_response(),
        Err(err) => upstream_error("lookup", err),
    }
}

/// An id this provider gave, a gallery address, or a bare gallery number.
async fn look_up(state: &AppState, id: &str) -> Result<BookMetadata, UpstreamError> {
    let gallery = match parse_provider_id(id) {
        Some(gallery) => gallery,
        None => match bare_gid(id) {
            Some(gid) => gallery_by_gid(state, gid)
                .await?
                .ok_or(UpstreamError::NotFound)?,
            None => return Err(UpstreamError::NotFound),
        },
    };
    let galleries = state
        .client
        .galleries(std::slice::from_ref(&gallery))
        .await?;
    galleries
        .get(&gallery.gid)
        .and_then(|value| map_gallery(value, &map_options(&state.cfg)))
        .ok_or(UpstreamError::NotFound)
}

async fn open(State(state): State<AppState>, Path(raw): Path<String>) -> Response {
    match parse_provider_id(&raw) {
        Some(gallery) => Redirect::temporary(&gallery.url(&state.cfg.gallery_base)).into_response(),
        None => error(StatusCode::NOT_FOUND, "Not found"),
    }
}

fn upstream_error(op: &str, err: UpstreamError) -> Response {
    match err {
        UpstreamError::RateLimited {
            retry_after_seconds,
        } => {
            let mut res = error(StatusCode::TOO_MANY_REQUESTS, "rate limited");
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_seconds));
            res
        }
        UpstreamError::NotFound => error(StatusCode::NOT_FOUND, "Not found"),
        err @ UpstreamError::Failed(_) => {
            eprintln!(
                "[provider.{op}] [fail] error={:?} - E-Hentai request failed",
                err.message()
            );
            error(StatusCode::BAD_GATEWAY, "E-Hentai unavailable")
        }
    }
}

fn deny_unauthorized(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    let token = state.cfg.auth_token.as_ref()?;
    let given = headers
        .get(header::AUTHORIZATION)
        .map(HeaderValue::as_bytes)
        .unwrap_or_default();
    (!constant_time_eq(given, token.as_bytes()))
        .then(|| error(StatusCode::UNAUTHORIZED, "Unauthorized"))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::extract::Request;
    use axum::routing::post;
    use serde_json::Value;

    use super::*;
    use crate::ehentai::ClientOptions;

    /// What the fake site was asked, and what it answers instead of results, when set.
    #[derive(Default)]
    struct Upstream {
        searches: Mutex<Vec<String>>,
        api_calls: Mutex<Vec<Value>>,
        cookies: Mutex<Vec<String>>,
        page_override: Mutex<Option<&'static str>>,
    }

    fn known_token(gid: u64) -> Option<&'static str> {
        match gid {
            1234567 => Some("0a1b2c3d4e"),
            2345678 => Some("1b2c3d4e5f"),
            3456789 => Some("2c3d4e5f6a"),
            _ => None,
        }
    }

    /// Answers like E-Hentai's search pages and API from the fixtures.
    async fn fake_ehentai(upstream: Arc<Upstream>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let pages = upstream.clone();
        let api = upstream.clone();
        let app = Router::new()
            .route(
                "/",
                get(move |request: Request| {
                    let upstream = pages.clone();
                    async move {
                        let query = request.uri().query().unwrap_or_default().to_string();
                        if let Some(cookie) = request.headers().get("cookie") {
                            upstream
                                .cookies
                                .lock()
                                .unwrap()
                                .push(cookie.to_str().unwrap().to_string());
                        }
                        upstream.searches.lock().unwrap().push(query.clone());
                        if let Some(page) = *upstream.page_override.lock().unwrap() {
                            return page.to_string();
                        }
                        if let Some(gid) = query
                            .split("gid%3A")
                            .nth(1)
                            .and_then(|rest| rest.split('&').next())
                            .and_then(|n| n.parse::<u64>().ok())
                        {
                            return match known_token(gid) {
                                Some(token) => format!(
                                    "<html><table class=\"itg gltc\"><tr><td><a href=\"https://e-hentai.org/g/{gid}/{token}/\"><div class=\"glink\">x</div></a></td></tr></table></html>"
                                ),
                                None => include_str!("../testdata/search-empty.html").into(),
                            };
                        }
                        if query.contains("Nothing") || query.contains("artist%3A%22wrong") {
                            return include_str!("../testdata/search-empty.html").into();
                        }
                        include_str!("../testdata/search-compact.html").into()
                    }
                }),
            )
            .route(
                "/api.php",
                post(move |body: String| {
                    let upstream = api.clone();
                    async move {
                        let request: Value = serde_json::from_str(&body).unwrap();
                        upstream.api_calls.lock().unwrap().push(request.clone());
                        let all: Value =
                            serde_json::from_str(include_str!("../testdata/gdata.json")).unwrap();
                        let list: Vec<Value> = request["gidlist"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|pair| {
                                let gid = pair[0].as_u64().unwrap();
                                let token = pair[1].as_str().unwrap();
                                all["gmetadata"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .find(|g| g["gid"] == gid && g["token"] == token)
                                    .cloned()
                                    .unwrap_or_else(|| {
                                        json!({ "gid": gid, "error": "Key missing, or incorrect key provided." })
                                    })
                            })
                            .collect();
                        Json(json!({ "gmetadata": list }))
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    fn config() -> Config {
        Config {
            auth_token: None,
            public_url: Some("http://localhost:8083".into()),
            gallery_base: "https://exhentai.org".into(),
            language: String::new(),
            search_gid: false,
            original_title: false,
            additional_tags: false,
            expunged: false,
        }
    }

    async fn provider(cfg: Config, upstream: Arc<Upstream>, exhentai: bool) -> String {
        let site = fake_ehentai(upstream).await;
        let client = Client::new(ClientOptions {
            site: site.clone(),
            api: format!("{site}/api.php"),
            user_agent: "test".into(),
            cookie: Some("ipb_member_id=1; ipb_pass_hash=abc".into()),
            exhentai,
            page_interval: Duration::ZERO,
            api_interval: Duration::ZERO,
            cache_ttl: Duration::from_secs(60),
        });
        let app = routes(Arc::new(cfg), Arc::new(client));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn get_json(url: &str) -> (u16, Value, Option<String>) {
        let res = reqwest::get(url).await.unwrap();
        let status = res.status().as_u16();
        let retry = res
            .headers()
            .get("retry-after")
            .map(|v| v.to_str().unwrap().to_string());
        let body = res.text().await.unwrap();
        (
            status,
            serde_json::from_str(&body).unwrap_or(Value::Null),
            retry,
        )
    }

    fn ids(body: &Value) -> Vec<String> {
        body["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["providerId"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn searches_the_quoted_title_with_the_artist_like_the_plugin() {
        let upstream = Arc::new(Upstream::default());
        let mut cfg = config();
        cfg.language = "english".into();
        cfg.expunged = true;
        let base = provider(cfg, upstream.clone(), true).await;
        let (status, body, _) = get_json(&format!(
            "{base}/search?query=Tom%20%26%20Jerry%27s%20Summer&author=Sample%20Artist&mediaType=book&limit=2"
        ))
        .await;
        assert_eq!(status, 200);
        assert_eq!(ids(&body), ["1234567_0a1b2c3d4e", "2345678_1b2c3d4e5f"]);
        assert_eq!(body["matches"][0]["mediaType"], "comic");
        assert_eq!(
            body["matches"][0]["url"],
            "https://exhentai.org/g/1234567/0a1b2c3d4e/"
        );
        assert_eq!(
            *upstream.searches.lock().unwrap(),
            ["advsearch=1&f_sfu=on&f_sft=on&f_sfl=on&f_search=%22Tom%20%26%20Jerry%27s%20Summer%22+artist%3A%22sample%20artist%22+language%3Aenglish&f_sh=on"]
        );
        // One API call for every gallery, with the login cookie on the search page.
        assert_eq!(upstream.api_calls.lock().unwrap().len(), 1);
        assert_eq!(upstream.api_calls.lock().unwrap()[0]["namespace"], json!(1));
        assert_eq!(
            *upstream.cookies.lock().unwrap(),
            ["ipb_member_id=1; ipb_pass_hash=abc"]
        );
    }

    #[tokio::test]
    async fn tries_again_without_an_artist_that_finds_nothing() {
        let upstream = Arc::new(Upstream::default());
        let base = provider(config(), upstream.clone(), false).await;
        let (status, body, _) =
            get_json(&format!("{base}/search?query=Title&author=Wrong%20Name")).await;
        assert_eq!(status, 200);
        assert_eq!(ids(&body).len(), 3);
        let searches = upstream.searches.lock().unwrap().clone();
        assert_eq!(searches.len(), 2);
        assert!(!searches[1].contains("artist"));
        // A name with other scripts is left out, as the plugin did.
        let (_, _, _) = get_json(&format!(
            "{base}/search?query=Title&author=%E8%A6%8B%E6%9C%AC"
        ))
        .await;
        assert!(!upstream.searches.lock().unwrap()[2].contains("artist"));
    }

    #[tokio::test]
    async fn a_typed_id_address_or_number_finds_that_gallery() {
        let upstream = Arc::new(Upstream::default());
        let base = provider(config(), upstream.clone(), false).await;
        for (query, want) in [
            ("2345678_1b2c3d4e5f", "2345678_1b2c3d4e5f"),
            ("2345678/1b2c3d4e5f", "2345678_1b2c3d4e5f"),
            (
                "https%3A%2F%2Fexhentai.org%2Fg%2F3456789%2F2c3d4e5f6a%2F",
                "3456789_2c3d4e5f6a",
            ),
            ("2345678", "2345678_1b2c3d4e5f"),
        ] {
            let (status, body, _) = get_json(&format!("{base}/search?query={query}")).await;
            assert_eq!(status, 200, "{query}");
            assert_eq!(ids(&body), [want], "{query}");
        }
        // Only the bare number needed a search page (for its token).
        assert_eq!(upstream.searches.lock().unwrap().len(), 1);
        // A number no gallery has is searched as a title.
        let (_, body, _) = get_json(&format!("{base}/search?query=1984")).await;
        assert_eq!(ids(&body).len(), 3);
    }

    #[tokio::test]
    async fn the_gid_in_a_title_is_searched_first_when_asked() {
        let upstream = Arc::new(Upstream::default());
        let mut cfg = config();
        cfg.search_gid = true;
        let base = provider(cfg, upstream.clone(), false).await;
        let (_, body, _) = get_json(&format!(
            "{base}/search?query=%5BCircle%5D%20Title%20%5B3456789%5D"
        ))
        .await;
        assert_eq!(ids(&body), ["3456789_2c3d4e5f6a"]);
        assert_eq!(
            *upstream.searches.lock().unwrap(),
            ["f_search=gid%3A3456789&f_sh=on"]
        );
    }

    #[tokio::test]
    async fn looks_up_ids_addresses_and_numbers() {
        let upstream = Arc::new(Upstream::default());
        let base = provider(config(), upstream.clone(), false).await;
        for id in [
            "1234567_0a1b2c3d4e",
            "1234567%2F0a1b2c3d4e",
            "https%3A%2F%2Fe-hentai.org%2Fg%2F1234567%2F0a1b2c3d4e%2F",
            "1234567",
        ] {
            let (status, body, _) = get_json(&format!("{base}/book/{id}")).await;
            assert_eq!(status, 200, "{id}");
            assert_eq!(body["providerId"], "1234567_0a1b2c3d4e", "{id}");
        }
        // Looked up once, then from the cache.
        assert_eq!(upstream.api_calls.lock().unwrap().len(), 1);
        for missing in ["1234567_ffffffffff", "9999999", "nonsense"] {
            let (status, _, _) = get_json(&format!("{base}/book/{missing}")).await;
            assert_eq!(status, 404, "{missing}");
        }
    }

    #[tokio::test]
    async fn opens_the_gallery() {
        let base = provider(config(), Arc::new(Upstream::default()), false).await;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let res = client
            .get(format!("{base}/open/1234567_0a1b2c3d4e"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 307);
        assert_eq!(
            res.headers()["location"],
            "https://exhentai.org/g/1234567/0a1b2c3d4e/"
        );
        let (info_status, info, _) = get_json(&format!("{base}/provider/info")).await;
        assert_eq!(info_status, 200);
        assert_eq!(info["key"], "ehentai");
        assert_eq!(info["bookUrlTemplate"], "http://localhost:8083/open/{id}");
    }

    #[tokio::test]
    async fn reports_bans_warnings_and_a_refused_login() {
        let upstream = Arc::new(Upstream::default());
        let base = provider(config(), upstream.clone(), true).await;

        *upstream.page_override.lock().unwrap() = Some("");
        let (status, _, _) = get_json(&format!("{base}/search?query=Title")).await;
        assert_eq!(status, 502);

        *upstream.page_override.lock().unwrap() = Some(include_str!("../testdata/too-fast.html"));
        let (status, _, retry) = get_json(&format!("{base}/search?query=Title")).await;
        assert_eq!((status, retry.as_deref()), (429, Some("30")));

        let upstream = Arc::new(Upstream::default());
        let base = provider(config(), upstream.clone(), false).await;
        *upstream.page_override.lock().unwrap() = Some(include_str!("../testdata/banned.html"));
        let (status, _, retry) = get_json(&format!("{base}/search?query=Title")).await;
        assert_eq!((status, retry.as_deref()), (429, Some("3591")));
        // Held: the next search does not reach the site at all.
        let asked = upstream.searches.lock().unwrap().len();
        let (status, _, _) = get_json(&format!("{base}/search?query=Title")).await;
        assert_eq!(status, 429);
        assert_eq!(upstream.searches.lock().unwrap().len(), asked);
    }

    #[tokio::test]
    async fn answers_the_contract_edges() {
        let mut cfg = config();
        cfg.auth_token = Some("secret".into());
        let base = provider(cfg, Arc::new(Upstream::default()), false).await;
        let (status, _, _) = get_json(&format!("{base}/search?query=Title")).await;
        assert_eq!(status, 401);
        let client = reqwest::Client::new();
        let search = |q: &str| {
            client
                .get(format!("{base}/search?{q}"))
                .header("Authorization", "secret")
                .send()
        };
        assert_eq!(search("query=").await.unwrap().status().as_u16(), 400);
        let body = |res: reqwest::Response| async move {
            serde_json::from_str::<Value>(&res.text().await.unwrap()).unwrap()
        };
        let audio = body(search("query=Title&mediaType=audiobook").await.unwrap()).await;
        assert_eq!(audio["matches"], json!([]));
        let none = body(search("query=Nothing").await.unwrap()).await;
        assert_eq!(none["matches"], json!([]));
    }
}
