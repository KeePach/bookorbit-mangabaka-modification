//! Reading typed ids and links. Nothing here touches the network.

use std::sync::OnceLock;

use regex::Regex;

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// What a typed id or a pasted link points at.
#[derive(Debug, PartialEq, Eq)]
pub enum Reference {
    /// A gallery number on the current site.
    Gallery(u64),
    /// A link from an older site (`/g/<id>/<key>`), whose numbers are not the current ones.
    OldLink(String),
}

fn host_in(host: &str, list: &[&str]) -> bool {
    list.iter().any(|allowed| {
        let allowed = allowed.to_ascii_lowercase();
        host == allowed || host.ends_with(&format!(".{allowed}"))
    })
}

/// A gallery number (`18063`, `#18063`), a link on a current mirror (`koakuma.moe/g/18063`), or an
/// old link (`https://schale.network/g/26414/cc60fae79d38`, `SchaleNetwork:/g/26414/cc60fae79d38`),
/// which is what the LANraragi plugin read from one-shot arguments, titles and `source:` tags.
pub fn reference(text: &str, mirrors: &[&str], old_sites: &[&str]) -> Option<Reference> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    static LEGACY: OnceLock<Regex> = OnceLock::new();
    static LINK: OnceLock<Regex> = OnceLock::new();
    let text = text.trim();
    if let Some(caps) = regex(&NUMBER, r"^#?([0-9]{1,10})$").captures(text) {
        return caps[1].parse().ok().map(Reference::Gallery);
    }
    if let Some(caps) = regex(
        &LEGACY,
        r"(?i)schale(?:\.?network)?:/g/([0-9]{1,10})/([0-9a-z]{6,40})",
    )
    .captures(text)
    {
        return Some(Reference::OldLink(format!(
            "https://schale.network/g/{}/{}",
            &caps[1],
            caps[2].to_ascii_lowercase()
        )));
    }
    for caps in regex(
        &LINK,
        r"(?i)(?:https?://)?([a-z0-9][a-z0-9.-]*\.[a-z]{2,})(?::[0-9]+)?/g/([0-9]{1,10})(?:/([0-9a-f]{8,40}))?(?:[/?#\s]|$)",
    )
    .captures_iter(text)
    {
        let host = caps[1].to_ascii_lowercase();
        let id = &caps[2];
        let key = caps.get(3).map(|m| m.as_str().to_ascii_lowercase());
        let current = host_in(&host, mirrors);
        match key {
            None if current => return id.parse().ok().map(Reference::Gallery),
            Some(key) if current || host_in(&host, old_sites) => {
                return Some(Reference::OldLink(format!("https://{host}/g/{id}/{key}")))
            }
            _ => {}
        }
    }
    None
}

/// A bot check (Cloudflare's, or Anubis's "Making sure you're not a bot!") instead of the site.
pub fn is_challenge(body: &str) -> bool {
    body.contains("Just a moment...")
        || body.contains("challenge-platform")
        || body.contains("cf-chl-")
        || body.contains("anubis_challenge")
        || body.contains("Making sure you&#39;re not a bot")
        || body.contains("Making sure you're not a bot")
}

/// Every byte outside the unreserved set as `%XX`.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mirrors::{MIRRORS, OLD_SITES};

    fn reference_of(text: &str) -> Option<Reference> {
        reference(text, MIRRORS, OLD_SITES)
    }

    #[test]
    fn reads_numbers_and_current_links() {
        for text in [
            "18063",
            "#18063",
            " https://koakuma.moe/g/18063 ",
            "koakuma.si/g/18063/read/1",
            "https://koakuma.moe/g/18063/download",
            "see https://koakuma.moe/g/18063?page=2 here",
        ] {
            assert_eq!(
                reference_of(text),
                Some(Reference::Gallery(18063)),
                "{text}"
            );
        }
        assert_eq!(reference_of("https://example.org/g/18063"), None);
        assert_eq!(reference_of("Giving the Boss the Business"), None);
        assert_eq!(reference_of("12345678901"), None);
    }

    #[test]
    fn reads_old_links_like_the_plugin() {
        let want = |host: &str| {
            Some(Reference::OldLink(format!(
                "https://{host}/g/26414/cc60fae79d38"
            )))
        };
        assert_eq!(
            reference_of("SchaleNetwork:/g/26414/cc60fae79d38"),
            want("schale.network")
        );
        assert_eq!(
            reference_of("source:Schale.Network:/g/26414/CC60FAE79D38"),
            want("schale.network")
        );
        assert_eq!(
            reference_of("https://anchira.moe/g/26414/cc60fae79d38"),
            want("anchira.moe")
        );
        assert_eq!(
            reference_of("niyaniya.moe/g/26414/cc60fae79d38/"),
            want("niyaniya.moe")
        );
        assert_eq!(
            reference_of("https://example.org/g/26414/cc60fae79d38"),
            None
        );
    }

    #[test]
    fn spots_bot_checks() {
        assert!(is_challenge(include_str!("../testdata/cloudflare.html")));
        assert!(is_challenge(include_str!("../testdata/anubis.html")));
        assert!(!is_challenge(include_str!(
            "../testdata/api-gallery-18063.json"
        )));
    }

    #[test]
    fn encodes_query_values() {
        assert_eq!(encode("title:\"a b\""), "title%3A%22a%20b%22");
        assert_eq!(encode("filter[q]"), "filter%5Bq%5D");
    }
}
