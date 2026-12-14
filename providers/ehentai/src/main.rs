mod ehentai;
mod mapping;
mod parse;
mod server;

use std::sync::Arc;
use std::time::Duration;

pub const VERSION: &str = "0.1.0";

/// The LANraragi plugin's settings, read from the environment once at start.
pub struct Config {
    pub auth_token: Option<String>,
    /// Where a browser reaches this provider (`PUBLIC_URL`), for the "open on E-Hentai" links.
    pub public_url: Option<String>,
    /// `https://e-hentai.org` or `https://exhentai.org`: where the galleries the records link to live.
    pub gallery_base: String,
    /// Added to every text search as `language:<this>`.
    pub language: String,
    /// Search `gid:<n>` first when the title has a `[number]`.
    pub search_gid: bool,
    /// Title from `title_jpn` (the original script) when the gallery has one.
    pub original_title: bool,
    /// `uploader:` and `timestamp:` tags, as the plugin's "additional metadata" option adds them.
    pub additional_tags: bool,
    /// Search expunged galleries only.
    pub expunged: bool,
}

#[tokio::main]
async fn main() {
    let port = env("PORT", "8080");
    let cookie = ehentai::cookie_header(
        &env("EH_IPB_MEMBER_ID", ""),
        &env("EH_IPB_PASS_HASH", ""),
        &env("EH_IGNEOUS", ""),
        &env("EH_STAR", ""),
    );
    // ExHentai whenever the login cookies are set (it shows nothing without them), unless
    // USE_EXHENTAI=false keeps the provider on e-hentai.org.
    let exhentai = cookie.is_some() && !env_is_false("USE_EXHENTAI");
    let gallery_base = if exhentai {
        "https://exhentai.org"
    } else {
        "https://e-hentai.org"
    };
    let site = env("EHENTAI_URL", gallery_base);
    let api = env("EHENTAI_API_URL", "https://api.e-hentai.org/api.php");
    let user_agent = env(
        "USER_AGENT",
        &format!("bookorbit-ehentai-provider/{VERSION}"),
    );
    let cfg = Config {
        auth_token: std::env::var("AUTH_TOKEN")
            .ok()
            .filter(|token| !token.is_empty()),
        public_url: std::env::var("PUBLIC_URL")
            .ok()
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| url.starts_with("http://") || url.starts_with("https://")),
        gallery_base: gallery_base.to_string(),
        language: env("SEARCH_LANGUAGE", "").trim().to_lowercase(),
        search_gid: env_bool("SEARCH_GID"),
        original_title: env_bool("ORIGINAL_TITLE"),
        additional_tags: env_bool("ADDITIONAL_TAGS"),
        expunged: env_bool("EXPUNGED_ONLY"),
    };
    // The plugin waited 4 s between archives, each a search page and an API call. Search pages
    // are what E-Hentai counts against an address, so they get the longer gap.
    let client = Arc::new(ehentai::Client::new(ehentai::ClientOptions {
        site,
        api,
        user_agent,
        cookie,
        exhentai,
        page_interval: env_millis("REQUEST_INTERVAL_MS", 3000),
        api_interval: env_millis("API_INTERVAL_MS", 1000),
        cache_ttl: Duration::from_secs(60 * env_u64("CACHE_MINUTES", 60).max(1)),
    }));
    let app = server::routes(Arc::new(cfg), client);

    let listener = tokio::net::TcpListener::bind((
        "0.0.0.0",
        port.parse::<u16>().expect("PORT must be a port number"),
    ))
    .await
    .expect("could not bind the port");
    eprintln!("[provider] [start] port={port} site={gallery_base} version={VERSION} - listening");
    axum::serve(listener, app).await.expect("server stopped");
}

fn env(key: &str, fallback: &str) -> String {
    std::env::var(key)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn env_bool(key: &str) -> bool {
    matches!(
        env(key, "").trim().to_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn env_is_false(key: &str) -> bool {
    matches!(
        env(key, "").trim().to_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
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
