//! Talking to E-Hentai / ExHentai: search pages and the JSON API, each paced, and API answers
//! kept for a while so a lookup right after a search costs nothing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::parse::{ban_seconds, gallery_links, too_fast, GalleryRef};

/// A search page is under 200 KB; an API answer for 25 galleries under 100 KB.
const MAX_BODY_BYTES: usize = 4 << 20;
/// Longer than this in a pacer's queue and the caller is told to come back later instead.
const MAX_QUEUE_WAIT: Duration = Duration::from_secs(15);
/// What the API accepts in one `gdata` call.
pub const MAX_GALLERIES_PER_CALL: usize = 25;
const MAX_CACHED: usize = 512;
/// How long search pages wait after E-Hentai says they come too fast. The plugin slept 15-50 s.
const TOO_FAST_PAUSE: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum UpstreamError {
    NotFound,
    RateLimited { retry_after_seconds: u64 },
    Failed(String),
}

impl UpstreamError {
    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "not found".into(),
            Self::RateLimited {
                retry_after_seconds,
            } => format!("rate limited for {retry_after_seconds}s"),
            Self::Failed(message) => message.clone(),
        }
    }
}

/// The cookies LANraragi's E-Hentai login plugin set, as one `Cookie` header. Member id and pass
/// hash are the login; `igneous` and `star` are sent when given. `None` without a login, or when a
/// value holds something no cookie can (so it never ends up in a header).
pub fn cookie_header(
    member_id: &str,
    pass_hash: &str,
    igneous: &str,
    star: &str,
) -> Option<String> {
    let (member_id, pass_hash) = (member_id.trim(), pass_hash.trim());
    if member_id.is_empty() || pass_hash.is_empty() {
        return None;
    }
    let fine = |value: &str| {
        value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'%'))
    };
    let mut parts = vec![
        format!("ipb_member_id={member_id}"),
        format!("ipb_pass_hash={pass_hash}"),
    ];
    for (name, value) in [("igneous", igneous.trim()), ("star", star.trim())] {
        if !value.is_empty() {
            parts.push(format!("{name}={value}"));
        }
    }
    if ![member_id, pass_hash, igneous.trim(), star.trim()]
        .iter()
        .all(|value| fine(value))
    {
        eprintln!("[provider] [start] warning=\"a cookie value has characters a cookie cannot hold\" - cookies not used");
        return None;
    }
    Some(parts.join("; "))
}

pub struct ClientOptions {
    pub site: String,
    pub api: String,
    pub user_agent: String,
    pub cookie: Option<String>,
    pub exhentai: bool,
    pub page_interval: Duration,
    pub api_interval: Duration,
    pub cache_ttl: Duration,
}

pub struct Client {
    site: String,
    api: String,
    cookie: Option<String>,
    exhentai: bool,
    http: reqwest::Client,
    pages: Pacer,
    api_pacer: Pacer,
    cache_ttl: Duration,
    cache: Mutex<HashMap<u64, (Instant, Arc<Value>)>>,
}

impl Client {
    pub fn new(options: ClientOptions) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(&options.user_agent)
            .build()
            .expect("could not build the HTTP client");
        Self {
            site: options.site.trim_end_matches('/').to_string(),
            api: options.api,
            cookie: options.cookie,
            exhentai: options.exhentai,
            http,
            pages: Pacer::new(options.page_interval),
            api_pacer: Pacer::new(options.api_interval),
            cache_ttl: options.cache_ttl,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn page_interval(&self) -> Duration {
        self.pages.interval
    }

    fn site_name(&self) -> &'static str {
        if self.exhentai {
            "exhentai.org"
        } else {
            "e-hentai.org"
        }
    }

    /// One search page (`query` is the part after `?`), read as the galleries it lists, best first.
    pub async fn search(&self, query: &str) -> Result<Vec<GalleryRef>, UpstreamError> {
        self.pages.wait().await?;
        let mut request = self
            .http
            .get(format!("{}/?{query}", self.site))
            .header("Accept", "text/html,*/*;q=0.8");
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        let html = self.read(request, self.site_name()).await?;
        if let Some(retry_after_seconds) = ban_seconds(&html) {
            eprintln!("[provider.search] [fail] retryAfter={retry_after_seconds} - {} banned this address for loading pages too fast", self.site_name());
            self.pages.hold(Duration::from_secs(retry_after_seconds));
            return Err(UpstreamError::RateLimited {
                retry_after_seconds,
            });
        }
        // ExHentai answers a visitor without a valid login with an empty page (or a picture).
        let head = html
            .chars()
            .take(512)
            .collect::<String>()
            .to_ascii_lowercase();
        if self.exhentai && !head.contains("<html") && !head.contains("<!doctype") {
            return Err(UpstreamError::Failed(
                "exhentai.org sent an empty page: the login cookies are missing, expired or refused"
                    .into(),
            ));
        }
        let found = gallery_links(&html);
        if too_fast(&html) {
            self.pages.hold(TOO_FAST_PAUSE);
            if found.is_empty() {
                return Err(UpstreamError::RateLimited {
                    retry_after_seconds: TOO_FAST_PAUSE.as_secs(),
                });
            }
        }
        Ok(found)
    }

    /// The API's record for each gallery it knows, by gid. Galleries it refuses (a wrong token, a
    /// deleted gallery) are left out.
    pub async fn galleries(
        &self,
        refs: &[GalleryRef],
    ) -> Result<HashMap<u64, Arc<Value>>, UpstreamError> {
        let mut out = HashMap::new();
        let mut missing = Vec::new();
        {
            let cache = self.cache.lock().expect("cache lock poisoned");
            for gallery in refs {
                match cache.get(&gallery.gid) {
                    Some((at, value))
                        if at.elapsed() < self.cache_ttl
                            && value["token"].as_str() == Some(gallery.token.as_str()) =>
                    {
                        out.insert(gallery.gid, value.clone());
                    }
                    _ => missing.push(gallery.clone()),
                }
            }
        }
        for chunk in missing.chunks(MAX_GALLERIES_PER_CALL) {
            for value in self.gdata(chunk).await? {
                let Some(gid) = value["gid"].as_u64() else {
                    continue;
                };
                if value.get("error").is_some() {
                    continue;
                }
                let value = Arc::new(value);
                self.remember(gid, value.clone());
                out.insert(gid, value);
            }
        }
        Ok(out)
    }

    async fn gdata(&self, refs: &[GalleryRef]) -> Result<Vec<Value>, UpstreamError> {
        self.api_pacer.wait().await?;
        let body = json!({
            "method": "gdata",
            "gidlist": refs.iter().map(|g| json!([g.gid, g.token])).collect::<Vec<_>>(),
            "namespace": 1,
        });
        let request = self
            .http
            .post(&self.api)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .body(body.to_string());
        let text = self.read(request, "api.e-hentai.org").await?;
        let answer: Value = serde_json::from_str(&text)
            .map_err(|_| UpstreamError::Failed("api.e-hentai.org answer is not JSON".into()))?;
        if let Some(error) = answer.get("error") {
            return Err(UpstreamError::Failed(format!(
                "api.e-hentai.org answered an error: {error}"
            )));
        }
        match answer.get("gmetadata") {
            Some(Value::Array(list)) => Ok(list.clone()),
            _ => Err(UpstreamError::Failed(
                "api.e-hentai.org answer has no gmetadata".into(),
            )),
        }
    }

    fn remember(&self, gid: u64, value: Arc<Value>) {
        let mut cache = self.cache.lock().expect("cache lock poisoned");
        let ttl = self.cache_ttl;
        cache.retain(|_, (at, _)| at.elapsed() < ttl);
        if cache.len() >= MAX_CACHED {
            if let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| *k) {
                cache.remove(&oldest);
            }
        }
        cache.insert(gid, (Instant::now(), value));
    }

    async fn read(
        &self,
        request: reqwest::RequestBuilder,
        host: &str,
    ) -> Result<String, UpstreamError> {
        let mut res = request
            .send()
            .await
            .map_err(|error| UpstreamError::Failed(format!("{host}: {error}")))?;
        match res.status().as_u16() {
            429 | 503 if res.headers().contains_key("retry-after") => {
                let retry_after_seconds = res
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .filter(|seconds| *seconds > 0)
                    .unwrap_or(60);
                return Err(UpstreamError::RateLimited {
                    retry_after_seconds,
                });
            }
            429 => {
                return Err(UpstreamError::RateLimited {
                    retry_after_seconds: 60,
                })
            }
            200..=299 => {}
            status => return Err(UpstreamError::Failed(format!("{host} answered {status}"))),
        }
        let mut body = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|error| UpstreamError::Failed(format!("{host}: {error}")))?
        {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(UpstreamError::Failed(format!("{host} answer too large")));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

/// Spaces request starts at least `interval` apart, across all callers.
pub struct Pacer {
    interval: Duration,
    next: Mutex<Instant>,
}

impl Pacer {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            next: Mutex::new(Instant::now()),
        }
    }

    /// No request before `pause` from now.
    pub fn hold(&self, pause: Duration) {
        let mut next = self.next.lock().expect("pacer lock poisoned");
        *next = (*next).max(Instant::now() + pause);
    }

    pub async fn wait(&self) -> Result<(), UpstreamError> {
        let start = {
            let mut next = self.next.lock().expect("pacer lock poisoned");
            let now = Instant::now();
            let start = (*next).max(now);
            let wait = start - now;
            if wait > MAX_QUEUE_WAIT {
                return Err(UpstreamError::RateLimited {
                    retry_after_seconds: wait.as_secs_f64().ceil() as u64,
                });
            }
            *next = start + self.interval;
            start
        };
        tokio::time::sleep_until(tokio::time::Instant::from_std(start)).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_login_cookie() {
        assert_eq!(cookie_header("", "hash", "", ""), None);
        assert_eq!(cookie_header("123", " ", "", ""), None);
        assert_eq!(
            cookie_header("123", "abc", "", "").as_deref(),
            Some("ipb_member_id=123; ipb_pass_hash=abc")
        );
        assert_eq!(
            cookie_header(" 123 ", "abc", "ig", "st").as_deref(),
            Some("ipb_member_id=123; ipb_pass_hash=abc; igneous=ig; star=st")
        );
        assert_eq!(cookie_header("123", "abc; evil=1", "", ""), None);
        assert_eq!(cookie_header("123", "abc", "x\r\ny", ""), None);
    }

    #[tokio::test]
    async fn a_held_pacer_turns_callers_away() {
        let pacer = Pacer::new(Duration::ZERO);
        pacer.wait().await.unwrap();
        pacer.hold(Duration::from_secs(120));
        match pacer.wait().await {
            Err(UpstreamError::RateLimited {
                retry_after_seconds,
            }) => assert!((119..=120).contains(&retry_after_seconds)),
            other => panic!("{other:?}"),
        }
    }
}
