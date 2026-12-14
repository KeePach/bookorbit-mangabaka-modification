use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use regex::Regex;
use serde_json::json;

use crate::mapping::{credits, map_gallery, BookMetadata, MAX_ID_LENGTH};
use crate::mirrors::{MIRRORS, OLD_SITES};
use crate::parse::{reference, Reference};
use crate::site::{Client, UpstreamError};
use crate::{Config, VERSION};

const DEFAULT_LIMIT: usize = 5;
/// The API's largest page.
const MAX_LIMIT: usize = 48;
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
        .with_state(AppState { cfg, client })
}

async fn info(State(state): State<AppState>) -> Response {
    let site = &state.cfg.site;
    Json(json!({
        "name": "Schale Network",
        "version": VERSION,
        "avatarUrl": format!("{site}/apple-touch-icon.png"),
        "specVersion": "1",
        "authenticationRequired": state.cfg.auth_token.is_some(),
        "key": "schalenetwork",
        "mediaTypes": ["comic"],
        "lookup": true,
        "supportedFields": [
            "title", "cover", "authors", "publisher", "publishedYear", "language", "pageCount",
            "genres", "tags"
        ],
        "searchParams": ["limit"],
        "idMaxLength": MAX_ID_LENGTH,
        "bookUrlTemplate": format!("{site}/g/{{id}}"),
        "coverShape": "portrait",
        "color": "#d9628c",
        // The site allows one search every 3 seconds.
        "rateLimit": {
            "maxConcurrency": 1,
            "minIntervalMs": state.client.search_interval().as_millis() as u64,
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
        .map_or(DEFAULT_LIMIT, |n| n.clamp(1, MAX_LIMIT));
    let found = tokio::time::timeout(REQUEST_TIMEOUT, find(&state, query, param("author"), limit))
        .await
        .unwrap_or_else(|_| Err(UpstreamError::Failed("timed out".into())));
    match found {
        Ok(matches) => Json(json!({ "matches": matches })).into_response(),
        Err(err) => upstream_error("search", err),
    }
}

/// A typed gallery number or link first; then the site's search, narrowest wording first.
async fn find(
    state: &AppState,
    query: &str,
    author: &str,
    limit: usize,
) -> Result<Vec<BookMetadata>, UpstreamError> {
    let site = &state.cfg.site;
    match reference(query, MIRRORS, OLD_SITES) {
        Some(Reference::Gallery(id)) => match state.client.gallery(id).await {
            Ok((mirror, gallery)) => return Ok(vec![map_gallery(&gallery, site, &mirror)]),
            // A number no gallery has may still be a title.
            Err(UpstreamError::NotFound) => {}
            Err(err) => return Err(err),
        },
        // The site's search finds a gallery by its source address pasted alone.
        Some(Reference::OldLink(link)) => {
            let (mirror, list) = state.client.search(&link, limit).await?;
            return Ok(list.iter().map(|g| map_gallery(g, site, &mirror)).collect());
        }
        None => {}
    }

    for wording in search_wordings(query, author) {
        match state.client.search(&wording, limit).await {
            Ok((_, list)) if list.is_empty() => continue,
            Ok((mirror, list)) => {
                return Ok(list
                    .iter()
                    .take(limit)
                    .map(|g| map_gallery(g, site, &mirror))
                    .collect())
            }
            Err(UpstreamError::BadQuery) => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(Vec::new())
}

/// What is typed into the site's search, in order, until one finds something: the title without
/// its bracketed parts as a phrase plus the artist or circle, the same phrase alone, then the title
/// as given. BookOrbit's author stands in for the brackets' names when it has one.
fn search_wordings(title: &str, author: &str) -> Vec<String> {
    let title = title.replace('"', " ");
    let core = without_brackets(&title);
    let (circle, artist) = credits(&title);
    let who = Some(
        author
            .split([',', ';', '&'])
            .next()
            .unwrap_or_default()
            .trim(),
    )
    .filter(|name| !name.is_empty() && name.is_ascii())
    .map(str::to_string)
    .or(artist)
    .or(circle)
    .filter(|name| name.is_ascii())
    .map(|name| name.to_lowercase().replace('"', " "));
    let mut out = Vec::new();
    if !core.is_empty() {
        if let Some(who) = &who {
            out.push(format!(
                "title:\"{core}\" (artist:\"{who}\" OR group:\"{who}\")"
            ));
        }
        out.push(format!("title:\"{core}\""));
    }
    let plain = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if !plain.is_empty() {
        out.push(plain);
    }
    let mut seen = HashSet::new();
    out.retain(|w| seen.insert(w.to_lowercase()));
    out
}

/// "(C101) [Circle (Artist)] Title (Parody) [English]" -> "Title".
fn without_brackets(title: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)|\{[^}]*\}").expect("valid regex"));
    re.replace_all(title, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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

/// A gallery number, a current link, or an old link (found through the site's search).
async fn look_up(state: &AppState, id: &str) -> Result<BookMetadata, UpstreamError> {
    let site = &state.cfg.site;
    match reference(id, MIRRORS, OLD_SITES) {
        Some(Reference::Gallery(id)) => {
            let (mirror, gallery) = state.client.gallery(id).await?;
            Ok(map_gallery(&gallery, site, &mirror))
        }
        Some(Reference::OldLink(link)) => {
            let (mirror, list) = match state.client.search(&link, 1).await {
                Err(UpstreamError::BadQuery) => return Err(UpstreamError::NotFound),
                other => other?,
            };
            list.first()
                .map(|g| map_gallery(g, site, &mirror))
                .ok_or(UpstreamError::NotFound)
        }
        None => Err(UpstreamError::NotFound),
    }
}

fn upstream_error(op: &str, err: UpstreamError) -> Response {
    match err {
        err @ UpstreamError::RateLimited {
            retry_after_seconds,
            ..
        } => {
            let mut res = error(StatusCode::TOO_MANY_REQUESTS, &err.message());
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_seconds));
            res
        }
        UpstreamError::NotFound => error(StatusCode::NOT_FOUND, "Not found"),
        err => {
            eprintln!(
                "[provider.{op}] [fail] error={:?} - Schale Network request failed",
                err.message()
            );
            error(StatusCode::BAD_GATEWAY, "Schale Network unavailable")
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
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
    use std::sync::Mutex;

    use axum::extract::Request;
    use serde_json::Value;

    use super::*;
    use crate::site::ClientOptions;

    const KEY: &str = "test-key";

    /// One fake mirror: what it was asked, and what it answers instead, when set.
    #[derive(Default)]
    struct Mirror {
        asked: Mutex<Vec<String>>,
        status: AtomicU16,
        bot_check: AtomicBool,
        searches_limited: AtomicBool,
    }

    fn decoded(query: &str) -> String {
        let bytes = query.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                out.push(u8::from_str_radix(&query[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    /// Answers like the site's API from the fixtures. Without the key: the age check. Searches:
    /// `giving` finds the real gallery, `many` three, a source address one, `bad syntax` is refused,
    /// anything with `artist:"wrong"` or `nothing` finds none.
    async fn fake_mirror(mirror: Arc<Mirror>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(move |request: Request| {
            let mirror = mirror.clone();
            async move {
                let path = request.uri().path().to_string();
                let query = decoded(request.uri().query().unwrap_or_default());
                mirror.asked.lock().unwrap().push(format!("{path}?{query}"));
                if mirror.bot_check.load(Ordering::SeqCst) {
                    return (StatusCode::OK, include_str!("../testdata/anubis.html"))
                        .into_response();
                }
                let status = mirror.status.load(Ordering::SeqCst);
                if status != 0 {
                    return StatusCode::from_u16(status).unwrap().into_response();
                }
                let authorized = request
                    .headers()
                    .get("authorization")
                    .is_some_and(|v| v.as_bytes() == format!("Bearer {KEY}").as_bytes());
                if !authorized {
                    return (
                        StatusCode::FORBIDDEN,
                        include_str!("../testdata/age-gate.json"),
                    )
                        .into_response();
                }
                if mirror.searches_limited.load(Ordering::SeqCst) && path == "/api/v1/galleries" {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "40")],
                        r#"{"errors":[{"status":"429","meta":{"retry":40}}]}"#,
                    )
                        .into_response();
                }
                let body = match path.as_str() {
                    "/api/v1/galleries" if query.contains("bad syntax") => {
                        return (StatusCode::BAD_REQUEST, r#"{"errors":[{"status":"400"}]}"#)
                            .into_response()
                    }
                    "/api/v1/galleries"
                        if query.contains("artist:\"wrong") || query.contains("nothing") =>
                    {
                        include_str!("../testdata/api-search-none.json")
                    }
                    "/api/v1/galleries" if query.contains("many") => {
                        include_str!("../testdata/api-search-many.json")
                    }
                    "/api/v1/galleries"
                        if query.contains("schale.network/g/26414")
                            || query.to_lowercase().contains("giving") =>
                    {
                        include_str!("../testdata/api-search-one.json")
                    }
                    "/api/v1/galleries" => include_str!("../testdata/api-search-none.json"),
                    "/api/v1/galleries/18063" => include_str!("../testdata/api-gallery-18063.json"),
                    _ => return StatusCode::NOT_FOUND.into_response(),
                };
                (StatusCode::OK, body).into_response()
            }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    fn config(auth_token: Option<&str>) -> Config {
        Config {
            auth_token: auth_token.map(str::to_string),
            site: "https://koakuma.moe".into(),
        }
    }

    async fn provider_with(mirrors: Vec<String>, cfg: Config, key: Option<&str>) -> String {
        let client = Client::new(ClientOptions {
            mirrors,
            user_agent: "test".into(),
            api_key: key.map(str::to_string),
            interval: Duration::ZERO,
            search_interval: Duration::ZERO,
            cache_ttl: Duration::from_secs(60),
            language: String::new(),
        });
        let app = routes(Arc::new(cfg), Arc::new(client));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    async fn provider(mirror: Arc<Mirror>) -> String {
        provider_with(vec![fake_mirror(mirror).await], config(None), Some(KEY)).await
    }

    async fn get_json(url: &str) -> (u16, Value) {
        let res = reqwest::get(url).await.unwrap();
        let status = res.status().as_u16();
        let body = res.text().await.unwrap();
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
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
    async fn searches_the_title_with_its_artist_in_one_call() {
        let mirror = Arc::new(Mirror::default());
        let base = provider(mirror.clone()).await;
        let (status, body) = get_json(&format!(
            "{base}/search?query=%5BEndo%20Yoshiki%5D%20Giving%20the%20Boss%20the%20Business&mediaType=book"
        ))
        .await;
        assert_eq!(status, 200);
        assert_eq!(ids(&body), ["18063"]);
        assert_eq!(body["matches"][0]["authors"], json!(["Endo Yoshiki"]));
        assert_eq!(body["matches"][0]["url"], "https://koakuma.moe/g/18063");
        assert_eq!(
            *mirror.asked.lock().unwrap(),
            ["/api/v1/galleries?filter[q]=title:\"Giving the Boss the Business\" (artist:\"endo yoshiki\" OR group:\"endo yoshiki\")&page[size]=5"]
        );
        // The search filled the cache: a lookup right after costs nothing.
        let (status, _) = get_json(&format!("{base}/book/18063")).await;
        assert_eq!(status, 200);
        assert_eq!(mirror.asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn widens_the_search_until_something_is_found() {
        let mirror = Arc::new(Mirror::default());
        let base = provider(mirror.clone()).await;
        let (_, body) = get_json(&format!(
            "{base}/search?query=Giving%20the%20Boss%20the%20Business&author=Wrong%20Name"
        ))
        .await;
        assert_eq!(ids(&body), ["18063"]);
        let asked = mirror.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2);
        assert!(asked[1].contains("filter[q]=title:\"Giving the Boss the Business\"&"));
        // A wording the site refuses moves on to the next; nothing anywhere is an empty answer.
        let (status, body) = get_json(&format!("{base}/search?query=bad%20syntax")).await;
        assert_eq!((status, ids(&body).len()), (200, 0));
        let (status, body) = get_json(&format!("{base}/search?query=nothing%20at%20all")).await;
        assert_eq!((status, ids(&body).len()), (200, 0));
    }

    #[tokio::test]
    async fn returns_up_to_the_limit() {
        let base = provider(Arc::default()).await;
        let (_, body) = get_json(&format!("{base}/search?query=many&limit=5")).await;
        assert_eq!(ids(&body), ["18063", "900001", "900002"]);
        let (_, body) = get_json(&format!("{base}/search?query=many&limit=2")).await;
        assert_eq!(ids(&body), ["18063", "900001"]);
    }

    #[tokio::test]
    async fn a_typed_number_or_link_finds_that_gallery() {
        let mirror = Arc::new(Mirror::default());
        let base = provider(mirror.clone()).await;
        for query in ["18063", "%2318063", "https%3A%2F%2Fkoakuma.si%2Fg%2F18063"] {
            let (status, body) = get_json(&format!("{base}/search?query={query}")).await;
            assert_eq!(
                (status, ids(&body)),
                (200, vec!["18063".to_string()]),
                "{query}"
            );
        }
        assert_eq!(*mirror.asked.lock().unwrap(), ["/api/v1/galleries/18063?"]);
        let (_, body) = get_json(&format!(
            "{base}/search?query=SchaleNetwork%3A%2Fg%2F26414%2Fcc60fae79d38"
        ))
        .await;
        assert_eq!(ids(&body), ["18063"]);
        // A number no gallery has is searched as a title.
        let (status, body) = get_json(&format!("{base}/search?query=1984")).await;
        assert_eq!((status, ids(&body).len()), (200, 0));
    }

    #[tokio::test]
    async fn looks_up_numbers_and_links() {
        let base = provider(Arc::default()).await;
        for id in [
            "18063",
            "https%3A%2F%2Fkoakuma.moe%2Fg%2F18063",
            "https%3A%2F%2Fschale.network%2Fg%2F26414%2Fcc60fae79d38",
        ] {
            let (status, body) = get_json(&format!("{base}/book/{id}")).await;
            assert_eq!(status, 200, "{id}");
            assert_eq!(body["providerId"], "18063", "{id}");
        }
        for missing in ["99999", "nonsense", "https%3A%2F%2Fexample.org%2Fg%2F18063"] {
            let (status, _) = get_json(&format!("{base}/book/{missing}")).await;
            assert_eq!(status, 404, "{missing}");
        }
    }

    #[tokio::test]
    async fn falls_back_to_the_next_mirror_and_rests_the_broken_one() {
        let down = Arc::new(Mirror::default());
        down.status.store(502, Ordering::SeqCst);
        let checked = Arc::new(Mirror::default());
        checked.bot_check.store(true, Ordering::SeqCst);
        let good = Arc::new(Mirror::default());
        let base = provider_with(
            vec![
                fake_mirror(down.clone()).await,
                fake_mirror(checked.clone()).await,
                fake_mirror(good.clone()).await,
            ],
            config(None),
            Some(KEY),
        )
        .await;
        let (status, body) = get_json(&format!("{base}/book/18063")).await;
        assert_eq!((status, body["providerId"].as_str()), (200, Some("18063")));
        let (status, _) = get_json(&format!("{base}/search?query=many")).await;
        assert_eq!(status, 200);
        assert_eq!(down.asked.lock().unwrap().len(), 1);
        assert_eq!(checked.asked.lock().unwrap().len(), 1);
        assert_eq!(good.asked.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn reports_the_age_check_throttles_and_the_contract_edges() {
        // No key: the age check, reported as a failure (and logged), not as "nothing found".
        let base = provider_with(vec![fake_mirror(Arc::default()).await], config(None), None).await;
        assert_eq!(
            get_json(&format!("{base}/search?query=giving")).await.0,
            502
        );
        assert_eq!(get_json(&format!("{base}/book/18063")).await.0, 502);

        let throttled = Arc::new(Mirror::default());
        throttled.status.store(429, Ordering::SeqCst);
        let base = provider(throttled).await;
        let res = reqwest::get(format!("{base}/book/18063")).await.unwrap();
        assert_eq!(res.status().as_u16(), 429);
        assert!(res.headers().contains_key("retry-after"));
        let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(body["error"], "the site rate limited the request for 60s");

        let base = provider_with(
            vec![fake_mirror(Arc::default()).await],
            config(Some("secret")),
            Some(KEY),
        )
        .await;
        assert_eq!(
            get_json(&format!("{base}/search?query=giving")).await.0,
            401
        );
        let client = reqwest::Client::new();
        let ask = |q: &str| {
            client
                .get(format!("{base}/search?{q}"))
                .header("Authorization", "secret")
                .send()
        };
        assert_eq!(ask("query=").await.unwrap().status().as_u16(), 400);
        let audio = ask("query=giving&mediaType=audiobook")
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&audio).unwrap()["matches"],
            json!([])
        );
        let (status, info) = get_json(&format!("{base}/provider/info")).await;
        assert_eq!(status, 200);
        assert_eq!(info["key"], "schalenetwork");
        assert_eq!(info["bookUrlTemplate"], "https://koakuma.moe/g/{id}");
    }

    #[tokio::test]
    async fn a_site_search_limit_holds_only_searches_and_says_so() {
        let mirror = Arc::new(Mirror::default());
        mirror.searches_limited.store(true, Ordering::SeqCst);
        let base = provider(mirror.clone()).await;
        let res = reqwest::get(format!("{base}/search?query=giving"))
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 429);
        assert_eq!(res.headers()["retry-after"], "40");
        let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(body["error"], "the site rate limited the request for 40s");
        // While the site's 40 s run, searches wait without asking it again...
        let res = reqwest::get(format!("{base}/search?query=giving"))
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 429);
        let body: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert!(body["error"]
            .as_str()
            .unwrap()
            .starts_with("the site rate limited"));
        assert_eq!(mirror.asked.lock().unwrap().len(), 1);
        // ...and a gallery read is not held.
        let (status, _) = get_json(&format!("{base}/book/18063")).await;
        assert_eq!(status, 200);
    }

    #[test]
    fn words_searches_from_the_title() {
        assert_eq!(
            search_wordings(
                "(C101) [Circle (Some Artist)] A Title (Parody) [English]",
                ""
            ),
            [
                "title:\"A Title\" (artist:\"some artist\" OR group:\"some artist\")",
                "title:\"A Title\"",
                "(C101) [Circle (Some Artist)] A Title (Parody) [English]",
            ]
        );
        assert_eq!(
            search_wordings("A Title", "Endo Yoshiki, Other"),
            [
                "title:\"A Title\" (artist:\"endo yoshiki\" OR group:\"endo yoshiki\")",
                "title:\"A Title\"",
                "A Title",
            ]
        );
        assert_eq!(search_wordings("[Only Brackets]", ""), ["[Only Brackets]"]);
    }
}
