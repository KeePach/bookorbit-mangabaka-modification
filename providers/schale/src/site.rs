//! Calling the site's API on the first mirror that answers, paced to its published limits, with
//! read galleries kept for a while.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::{error_code, gallery_document, gallery_list, Gallery};
use crate::parse::{encode, is_challenge};

const MAX_BODY_BYTES: usize = 4 << 20;
/// Longer than this in a pacer's queue and the caller is told to come back later instead.
const MAX_QUEUE_WAIT: Duration = Duration::from_secs(15);
/// How long a mirror that failed is passed over.
const MIRROR_REST: Duration = Duration::from_secs(5 * 60);
const MAX_CACHED: usize = 512;

#[derive(Debug)]
pub enum UpstreamError {
    NotFound,
    /// `by_site`: the site answered 429 (or 503, maintenance), or its `Retry-After` is still
    /// running; otherwise this provider's own pacing turned the request away because too many
    /// were already waiting.
    RateLimited {
        retry_after_seconds: u64,
        by_site: bool,
    },
    /// The API refused the search's wording (`400`).
    BadQuery,
    Failed(String),
}

impl UpstreamError {
    pub fn message(&self) -> String {
        match self {
            Self::NotFound => "not found".into(),
            Self::RateLimited {
                retry_after_seconds,
                by_site: true,
            } => format!("the site rate limited the request for {retry_after_seconds}s"),
            Self::RateLimited {
                retry_after_seconds,
                by_site: false,
            } => format!(
                "too many requests waiting in this provider; try again in {retry_after_seconds}s"
            ),
            Self::BadQuery => "the site refused the search wording".into(),
            Self::Failed(message) => message.clone(),
        }
    }
}

pub struct ClientOptions {
    /// Base addresses in order of preference (`https://koakuma.moe`).
    pub mirrors: Vec<String>,
    pub user_agent: String,
    pub api_key: Option<String>,
    /// Gap between API calls (the site allows 120 a minute signed out, 240 with a key).
    pub interval: Duration,
    /// Gap between searches (the site allows one every 3 seconds).
    pub search_interval: Duration,
    pub cache_ttl: Duration,
    /// Language codes for searches (`en,ja`), the API's own `filter[lang]`.
    pub language: String,
}

pub struct Client {
    mirrors: Vec<String>,
    http: reqwest::Client,
    api_key: Option<String>,
    pacer: Pacer,
    search_pacer: Pacer,
    cache_ttl: Duration,
    language: String,
    resting: Mutex<HashMap<String, Instant>>,
    cache: Mutex<HashMap<u64, (Instant, Arc<Gallery>)>>,
}

impl Client {
    pub fn new(options: ClientOptions) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(3))
            .user_agent(&options.user_agent)
            .build()
            .expect("could not build the HTTP client");
        Self {
            mirrors: options
                .mirrors
                .into_iter()
                .map(|m| m.trim_end_matches('/').to_string())
                .collect(),
            http,
            api_key: options.api_key,
            pacer: Pacer::new("api", options.interval),
            search_pacer: Pacer::new("search", options.search_interval),
            cache_ttl: options.cache_ttl,
            language: options.language,
            resting: Mutex::new(HashMap::new()),
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn search_interval(&self) -> Duration {
        self.search_pacer.interval
    }

    /// The site's search for `query` (its own search syntax), best match first, and the mirror
    /// that answered (for covers given as paths).
    pub async fn search(
        &self,
        query: &str,
        size: usize,
    ) -> Result<(String, Vec<Arc<Gallery>>), UpstreamError> {
        let mut path = format!(
            "/api/v1/galleries?{}={}&{}={size}",
            encode("filter[q]"),
            encode(query),
            encode("page[size]"),
        );
        if !self.language.is_empty() {
            path.push_str(&format!(
                "&{}={}",
                encode("filter[lang]"),
                encode(&self.language)
            ));
        }
        self.search_pacer.wait().await?;
        let (mirror, doc) = self.get(&path).await?;
        let list = gallery_list(&doc).ok_or_else(|| {
            UpstreamError::Failed(format!("{mirror} answered the search with no gallery list"))
        })?;
        let list = list
            .into_iter()
            .map(|gallery| {
                let gallery = Arc::new(gallery);
                self.remember(gallery.clone());
                gallery
            })
            .collect();
        Ok((mirror, list))
    }

    pub async fn gallery(&self, id: u64) -> Result<(String, Arc<Gallery>), UpstreamError> {
        if let Some(hit) = self.cached(id) {
            return Ok(hit);
        }
        let (mirror, doc) = self.get(&format!("/api/v1/galleries/{id}")).await?;
        let gallery = Arc::new(gallery_document(&doc).ok_or_else(|| {
            UpstreamError::Failed(format!("{mirror} answered gallery {id} with no gallery"))
        })?);
        self.remember(gallery.clone());
        Ok((mirror, gallery))
    }

    /// One API answer from the first mirror that gives one. What the site itself decides (not
    /// found, throttled, refused) is final; a mirror that is down or shows a bot check is passed
    /// over for the next.
    async fn get(&self, path: &str) -> Result<(String, Value), UpstreamError> {
        let now = Instant::now();
        let awake: Vec<&String> = {
            let resting = self.resting.lock().expect("mirror lock poisoned");
            self.mirrors
                .iter()
                .filter(|m| resting.get(*m).is_none_or(|until| *until <= now))
                .collect()
        };
        let order: Vec<&String> = if awake.is_empty() {
            self.mirrors.iter().collect()
        } else {
            awake
        };
        let mut failures = Vec::new();
        for mirror in order {
            self.pacer.wait().await?;
            match self.fetch(mirror, path).await {
                Ok(doc) => {
                    self.resting
                        .lock()
                        .expect("mirror lock poisoned")
                        .remove(mirror);
                    return Ok((mirror.clone(), doc));
                }
                Err(Fetch::Answer(err)) => return Err(err),
                Err(Fetch::Mirror(reason)) => {
                    eprintln!(
                        "[provider.fetch] [fail] mirror={mirror} error={reason:?} - trying the next mirror"
                    );
                    self.resting
                        .lock()
                        .expect("mirror lock poisoned")
                        .insert(mirror.clone(), Instant::now() + MIRROR_REST);
                    failures.push(format!("{mirror}: {reason}"));
                }
            }
        }
        Err(UpstreamError::Failed(format!(
            "no mirror answered ({})",
            failures.join("; ")
        )))
    }

    async fn fetch(&self, mirror: &str, path: &str) -> Result<Value, Fetch> {
        let mut request = self
            .http
            .get(format!("{mirror}{path}"))
            .header("Accept", "application/vnd.api+json");
        if let Some(key) = &self.api_key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        let mut res = request
            .send()
            .await
            .map_err(|error| Fetch::Mirror(short_error(&error)))?;
        let status = res.status().as_u16();
        let retry_after = res
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|seconds| *seconds > 0);
        let mut body = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|error| Fetch::Mirror(short_error(&error)))?
        {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(Fetch::Mirror("answer too large".into()));
            }
            body.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&body);
        if is_challenge(&text) {
            return Err(Fetch::Mirror(format!(
                "bot check instead of the API ({status})"
            )));
        }
        let doc: Option<Value> = serde_json::from_str(&text).ok();
        let code = doc.as_ref().and_then(error_code).unwrap_or_default();
        let answer = |err| Err(Fetch::Answer(err));
        match status {
            200..=299 => doc.ok_or_else(|| Fetch::Mirror(format!("answered {status} without JSON"))),
            404 | 410 => answer(UpstreamError::NotFound),
            400 => answer(UpstreamError::BadQuery),
            429 | 503 => {
                let retry_after_seconds = retry_after.unwrap_or(60);
                eprintln!(
                    "[provider.fetch] [fail] mirror={mirror} status={status} retryAfter={retry_after_seconds} path={:?} - {}",
                    path.split('?').next().unwrap_or_default(),
                    if status == 429 {
                        "the site rate limited the request"
                    } else {
                        "the site is in maintenance"
                    }
                );
                // A search limit only holds searches; the per-minute limit holds everything.
                if status == 429 && path.contains("filter%5Bq%5D") {
                    self.search_pacer.hold(Duration::from_secs(retry_after_seconds));
                } else {
                    self.pacer.hold(Duration::from_secs(retry_after_seconds));
                }
                answer(UpstreamError::RateLimited {
                    retry_after_seconds,
                    by_site: true,
                })
            }
            401 => answer(UpstreamError::Failed(
                "the site refused SCHALE_API_KEY (wrong, expired or revoked, or the account is restricted)"
                    .into(),
            )),
            403 if code == "age-gate" => answer(UpstreamError::Failed(if self.api_key.is_some() {
                "age check: the API key needs the read scope, and its account must have confirmed it is 18 or older on the site".into()
            } else {
                "age check: set SCHALE_API_KEY to an API key (with the read scope) of an account that has confirmed it is 18 or older".into()
            })),
            403 if code == "insufficient-scope" => answer(UpstreamError::Failed(
                "the API key lacks the read scope".into(),
            )),
            403 if doc.is_some() => answer(UpstreamError::Failed(format!(
                "the site refused the request ({})",
                if code.is_empty() { "403" } else { &code }
            ))),
            status => Err(Fetch::Mirror(format!("answered {status}"))),
        }
    }

    fn cached(&self, id: u64) -> Option<(String, Arc<Gallery>)> {
        let cache = self.cache.lock().expect("cache lock poisoned");
        cache
            .get(&id)
            .filter(|(at, _)| at.elapsed() < self.cache_ttl)
            .map(|(_, gallery)| (self.mirrors[0].clone(), gallery.clone()))
    }

    fn remember(&self, gallery: Arc<Gallery>) {
        let mut cache = self.cache.lock().expect("cache lock poisoned");
        let ttl = self.cache_ttl;
        cache.retain(|_, (at, _)| at.elapsed() < ttl);
        if cache.len() >= MAX_CACHED {
            if let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| *k) {
                cache.remove(&oldest);
            }
        }
        cache.insert(gallery.id, (Instant::now(), gallery));
    }
}

enum Fetch {
    /// What the site said; no other mirror would say otherwise.
    Answer(UpstreamError),
    /// This mirror is not serving; the next one may.
    Mirror(String),
}

fn short_error(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "timed out".into()
    } else if error.is_connect() {
        "could not connect".into()
    } else {
        error.to_string()
    }
}

/// Spaces request starts at least `interval` apart, across all callers.
pub struct Pacer {
    name: &'static str,
    interval: Duration,
    next: Mutex<Instant>,
    /// Until when the site's `Retry-After` holds this pacer, for the log.
    held_until: Mutex<Option<Instant>>,
}

impl Pacer {
    pub fn new(name: &'static str, interval: Duration) -> Self {
        Self {
            name,
            interval,
            next: Mutex::new(Instant::now()),
            held_until: Mutex::new(None),
        }
    }

    /// No request before `pause` from now (the site's `Retry-After`).
    pub fn hold(&self, pause: Duration) {
        let until = Instant::now() + pause;
        let mut next = self.next.lock().expect("pacer lock poisoned");
        *next = (*next).max(until);
        *self.held_until.lock().expect("pacer lock poisoned") = Some(until);
    }

    pub async fn wait(&self) -> Result<(), UpstreamError> {
        let start = {
            let mut next = self.next.lock().expect("pacer lock poisoned");
            let now = Instant::now();
            let start = (*next).max(now);
            let wait = start - now;
            if wait > MAX_QUEUE_WAIT {
                let retry_after_seconds = wait.as_secs_f64().ceil() as u64;
                let by_site = self
                    .held_until
                    .lock()
                    .expect("pacer lock poisoned")
                    .is_some_and(|until| until > now);
                eprintln!(
                    "[provider.queue] [fail] queue={} waitSeconds={retry_after_seconds} - {}",
                    self.name,
                    if by_site {
                        "still waiting out the site's rate limit"
                    } else {
                        "too many requests at once; this provider turned one away"
                    }
                );
                return Err(UpstreamError::RateLimited {
                    retry_after_seconds,
                    by_site,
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

    fn turned_away(result: Result<(), UpstreamError>) -> (u64, bool) {
        match result {
            Err(UpstreamError::RateLimited {
                retry_after_seconds,
                by_site,
            }) => (retry_after_seconds, by_site),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn its_own_queue_turns_requests_away_as_its_own() {
        let pacer = Pacer::new("search", Duration::from_secs(10));
        pacer.wait().await.unwrap();
        // The next takes the slot 10 s from now (the wait is left after a moment, its slot kept).
        let _ = tokio::time::timeout(Duration::from_millis(5), pacer.wait()).await;
        // The one after would start 20 s from now: past the 15 s queue.
        let (seconds, by_site) = turned_away(pacer.wait().await);
        assert!((19..=20).contains(&seconds), "{seconds}");
        assert!(!by_site);
    }

    #[tokio::test]
    async fn a_held_pacer_turns_requests_away_as_the_sites() {
        let pacer = Pacer::new("api", Duration::ZERO);
        pacer.hold(Duration::from_secs(60));
        let (seconds, by_site) = turned_away(pacer.wait().await);
        assert!((59..=60).contains(&seconds));
        assert!(by_site);
    }
}
