//! Reading E-Hentai's addresses, ids and search pages. Nothing here touches the network.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;

/// A gallery is a number and a 10-character token; the API needs both.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GalleryRef {
    pub gid: u64,
    pub token: String,
}

impl GalleryRef {
    /// `{gid}_{token}`. A slash would be escaped on its way into `/book/{id}`.
    pub fn provider_id(&self) -> String {
        format!("{}_{}", self.gid, self.token)
    }

    pub fn url(&self, base: &str) -> String {
        format!("{base}/g/{}/{}/", self.gid, self.token)
    }
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("valid regex"))
}

/// A gallery address anywhere in `text`, on either site, with or without `https://`. This is what
/// the plugin's one-shot argument and `source:` tag were read with.
pub fn gallery_in_text(text: &str) -> Option<GalleryRef> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let caps = regex(
        &RE,
        r"(?i)e(?:x|-)hentai\.org/g/([0-9]{1,12})/([0-9a-f]{10})(?:[/?#\s]|$)",
    )
    .captures(text)?;
    Some(GalleryRef {
        gid: caps[1].parse().ok()?,
        token: caps[2].to_ascii_lowercase(),
    })
}

/// An id this provider issued (`123_abcdef0123`), also written `123/abcdef0123`, or a pasted
/// gallery address, which is what someone types in BookOrbit's provider id field.
pub fn parse_provider_id(id: &str) -> Option<GalleryRef> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let id = id.trim();
    if let Some(caps) = regex(&RE, r"^([0-9]{1,12})[_/]([0-9a-fA-F]{10})/?$").captures(id) {
        return Some(GalleryRef {
            gid: caps[1].parse().ok()?,
            token: caps[2].to_ascii_lowercase(),
        });
    }
    gallery_in_text(id)
}

/// The first `[number]` in a title, as the plugin read it, such as `[1234567]` in a file named
/// after its gallery.
pub fn gid_in_title(title: &str) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    regex(&RE, r"\[([0-9]{1,12})\]")
        .captures(title)
        .and_then(|caps| caps[1].parse().ok())
}

/// Galleries on a search page, in the order the site ranked them. Read from the gallery links,
/// so it works in every display mode (Minimal, Compact, Extended, Thumbnail), and from the result
/// list on, so nothing above it counts.
pub fn gallery_links(html: &str) -> Vec<GalleryRef> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let start = html.find("class=\"itg").unwrap_or(0);
    let mut seen = HashSet::new();
    regex(&RE, r#"href="[^"]*?/g/([0-9]{1,12})/([0-9a-f]{10})/?""#)
        .captures_iter(&html[start..])
        .filter_map(|caps| {
            Some(GalleryRef {
                gid: caps[1].parse().ok()?,
                token: caps[2].to_string(),
            })
        })
        .filter(|gallery| seen.insert(gallery.gid))
        .collect()
}

/// Seconds left on the ban E-Hentai puts an address under for loading pages too fast, or `None`
/// when the page is not that notice.
pub fn ban_seconds(html: &str) -> Option<u64> {
    static RE: OnceLock<Regex> = OnceLock::new();
    if !html.contains("Your IP address has been") {
        return None;
    }
    let tail = html.split("expires in").nth(1).unwrap_or_default();
    let tail = tail.split(['.', '<']).next().unwrap_or_default();
    let seconds: u64 = regex(&RE, r"(\d+)\s+(day|hour|minute|second)s?")
        .captures_iter(tail)
        .map(|caps| {
            let n: u64 = caps[1].parse().unwrap_or(0);
            n * match &caps[2] {
                "day" => 86_400,
                "hour" => 3_600,
                "minute" => 60,
                _ => 1,
            }
        })
        .sum();
    Some(if seconds == 0 { 3_600 } else { seconds })
}

/// The warning E-Hentai shows just before it bans an address.
pub fn too_fast(html: &str) -> bool {
    html.contains("You are opening")
}

/// What `uri_escape_utf8` did in the plugin: every byte outside the unreserved set as `%XX`.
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

/// The API sends titles with HTML entities in them (`&amp;`, `&#039;`).
pub fn html_unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = &rest[1..end];
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32),
            }?;
            Some((ch, end))
        });
        match decoded {
            Some((ch, end)) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gallery(gid: u64, token: &str) -> GalleryRef {
        GalleryRef {
            gid,
            token: token.into(),
        }
    }

    #[test]
    fn reads_gallery_addresses_like_the_plugin() {
        let want = Some(gallery(1234567, "0a1b2c3d4e"));
        for text in [
            "https://e-hentai.org/g/1234567/0a1b2c3d4e/",
            "http://exhentai.org/g/1234567/0a1b2c3d4e",
            "e-hentai.org/g/1234567/0A1B2C3D4E/?p=2",
            "see https://e-hentai.org/g/1234567/0a1b2c3d4e/ for it",
        ] {
            assert_eq!(gallery_in_text(text), want, "{text}");
        }
        assert_eq!(gallery_in_text("https://e-hentai.org/g/1234567/"), None);
        assert_eq!(
            gallery_in_text("https://example.org/g/1234567/0a1b2c3d4e/"),
            None
        );
    }

    #[test]
    fn reads_its_own_ids_and_pasted_addresses() {
        let want = Some(gallery(1234567, "0a1b2c3d4e"));
        assert_eq!(parse_provider_id("1234567_0a1b2c3d4e"), want);
        assert_eq!(parse_provider_id("1234567/0a1b2c3d4e/"), want);
        assert_eq!(
            parse_provider_id(" https://exhentai.org/g/1234567/0a1b2c3d4e/ "),
            want
        );
        assert_eq!(
            gallery(1234567, "0a1b2c3d4e").provider_id(),
            "1234567_0a1b2c3d4e"
        );
        for bad in [
            "",
            "1234567",
            "1234567_xyz",
            "../etc",
            "1234567_0a1b2c3d4e5",
        ] {
            assert_eq!(parse_provider_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn finds_the_first_bracketed_number() {
        assert_eq!(
            gid_in_title("[Circle] Title [English] [1234567]"),
            Some(1234567)
        );
        assert_eq!(gid_in_title("Title [42] [1234567]"), Some(42));
        assert_eq!(gid_in_title("[Circle (Artist)] Title [English]"), None);
    }

    #[test]
    fn lists_galleries_in_every_display_mode() {
        for file in [
            include_str!("../testdata/search-compact.html"),
            include_str!("../testdata/search-thumbnail.html"),
        ] {
            let found = gallery_links(file);
            assert_eq!(
                found,
                vec![
                    gallery(1234567, "0a1b2c3d4e"),
                    gallery(2345678, "1b2c3d4e5f"),
                    gallery(3456789, "2c3d4e5f6a"),
                ]
            );
        }
        assert!(gallery_links(include_str!("../testdata/search-empty.html")).is_empty());
    }

    #[test]
    fn reads_the_ban_notice() {
        assert_eq!(
            ban_seconds(include_str!("../testdata/banned.html")),
            Some(59 * 60 + 51)
        );
        assert_eq!(
            ban_seconds("Your IP address has been temporarily banned. The ban expires in 2 hours and 1 second."),
            Some(7201)
        );
        assert_eq!(
            ban_seconds(include_str!("../testdata/search-compact.html")),
            None
        );
        assert!(too_fast(include_str!("../testdata/too-fast.html")));
    }

    #[test]
    fn encodes_like_uri_escape_utf8() {
        assert_eq!(
            encode("\"Title\" artist:\"a b\""),
            "%22Title%22%20artist%3A%22a%20b%22"
        );
        assert_eq!(encode("é"), "%C3%A9");
    }

    #[test]
    fn unescapes_titles() {
        assert_eq!(
            html_unescape("Tom &amp; Jerry&#039;s &quot;Day&quot; &#x41; &bogus; & more"),
            "Tom & Jerry's \"Day\" A &bogus; & more"
        );
    }
}
