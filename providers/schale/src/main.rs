mod api;
mod mapping;
mod mirrors;
mod parse;
mod server;
mod site;

use std::sync::Arc;
use std::time::Duration;

pub const VERSION: &str = "0.1.1";

pub struct Config {
    pub auth_token: Option<String>,
    /// Where records link to: the first mirror (`https://koakuma.moe`).
    pub site: String,
}

#[tokio::main]
async fn main() {
    let port = env("PORT", "8080");
    // The mirrors live in `src/mirrors.rs`. `SCHALE_TEST_URLS` (comma-separated base addresses)
    // replaces them only for tests against a fake site.
    let mirrors: Vec<String> = match std::env::var("SCHALE_TEST_URLS") {
        Ok(urls) if !urls.trim().is_empty() => urls
            .split(',')
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
            .collect(),
        _ => mirrors::MIRRORS
            .iter()
            .map(|host| format!("https://{}", host.trim().trim_matches('/')))
            .collect(),
    };
    assert!(!mirrors.is_empty(), "src/mirrors.rs lists no mirror");
    let site = format!(
        "https://{}",
        mirrors::MIRRORS.first().copied().unwrap_or("koakuma.moe")
    );
    let api_key = std::env::var("SCHALE_API_KEY")
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty());
    if api_key.is_none() {
        eprintln!(
            "[provider] [start] warning=\"SCHALE_API_KEY is not set\" - the site answers every request with its age check until it is"
        );
    }
    let cfg = Config {
        auth_token: std::env::var("AUTH_TOKEN")
            .ok()
            .filter(|token| !token.is_empty()),
        site,
    };
    let client = Arc::new(site::Client::new(site::ClientOptions {
        mirrors: mirrors.clone(),
        user_agent: env(
            "USER_AGENT",
            &format!("bookorbit-schale-provider/{VERSION}"),
        ),
        api_key,
        // Inside the published limits: 240 calls a minute with a key, one search every 3 s. The
        // search window slides on the site's clock, so searches leave 3.5 s apart: network delays
        // must not land two inside one window.
        interval: env_millis("REQUEST_INTERVAL_MS", 500),
        search_interval: env_millis("SEARCH_INTERVAL_MS", 3500),
        cache_ttl: Duration::from_secs(60 * env_u64("CACHE_MINUTES", 60).max(1)),
        language: env("SEARCH_LANGUAGE", "").trim().to_lowercase(),
    }));
    let app = server::routes(Arc::new(cfg), client);

    let listener = tokio::net::TcpListener::bind((
        "0.0.0.0",
        port.parse::<u16>().expect("PORT must be a port number"),
    ))
    .await
    .expect("could not bind the port");
    eprintln!(
        "[provider] [start] port={port} mirrors={} version={VERSION} - listening",
        mirrors.join(",")
    );
    axum::serve(listener, app).await.expect("server stopped");
}

fn env(key: &str, fallback: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn env_u64(key: &str, fallback: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(fallback)
}

fn env_millis(key: &str, fallback: u64) -> Duration {
    Duration::from_millis(env_u64(key, fallback))
}
