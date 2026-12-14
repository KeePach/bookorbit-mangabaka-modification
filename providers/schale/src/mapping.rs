//! An API gallery as a BookOrbit book, split into fields the way the E-Hentai provider does.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::api::Gallery;

/// A pasted link is accepted as an id too, so the limit leaves room for one.
pub const MAX_ID_LENGTH: usize = 300;

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BookMetadata {
    pub media_type: &'static str,
    pub provider_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub publisher: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub published_year: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub published_date: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cover: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// `site` is where records link to (the first mirror), `served_from` the mirror that answered,
/// for a cover given as a path.
pub fn map_gallery(gallery: &Gallery, site: &str, served_from: &str) -> BookMetadata {
    let (circle, artist) = credits(&gallery.title);

    // The plugin wrote `tag:` tags without their namespace; the other namespaces stay.
    let mut tags: Vec<String> = gallery
        .tags
        .iter()
        .map(|tag| tag.strip_prefix("tag:").unwrap_or(tag).to_string())
        .collect();
    if !gallery.category.is_empty() {
        tags.push(format!("category:{}", gallery.category.to_lowercase()));
    }

    let cover = if gallery.cover.starts_with("https://") || gallery.cover.starts_with("http://") {
        gallery.cover.clone()
    } else if gallery.cover.starts_with('/') {
        format!("{served_from}{}", gallery.cover)
    } else {
        String::new()
    };
    let path = if gallery.path.starts_with('/') {
        gallery.path.clone()
    } else {
        format!("/g/{}", gallery.id)
    };
    let date = if is_iso_date(&gallery.date) {
        gallery.date.clone()
    } else {
        String::new()
    };

    BookMetadata {
        media_type: "comic",
        provider_id: gallery.id.to_string(),
        title: gallery.title.clone(),
        authors: artist.into_iter().collect(),
        publisher: circle.unwrap_or_default(),
        published_year: date.get(..4).unwrap_or_default().to_string(),
        published_date: date,
        language_code: language_code(&gallery.flag),
        pages: gallery.pages,
        genres: if gallery.category.is_empty() {
            Vec::new()
        } else {
            vec![gallery.category.clone()]
        },
        tags,
        cover,
        url: format!("{site}{path}"),
    }
}

/// The names in a title's first square brackets, as galleries are named:
/// `[Circle (Artist)] Title` gives the circle and the artist, `[Name] Title` a name alone (an
/// artist or a circle). The API has no artist field, so this is where authors come from.
pub fn credits(title: &str) -> (Option<String>, Option<String>) {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^\s*(?:\([^)]*\)\s*)?\[([^\]\(]+?)\s*(?:\(([^)]+)\))?\s*\]")
            .expect("valid regex")
    });
    let Some(caps) = re.captures(title) else {
        return (None, None);
    };
    let first = caps[1].trim().to_string();
    match caps.get(2) {
        Some(artist) => (Some(first), Some(artist.as_str().trim().to_string())),
        None => (None, Some(first)),
    }
}

/// The API gives the language as a flag's code (`jp` for Japanese).
fn language_code(flag: &str) -> String {
    match flag {
        "jp" | "ja" => "ja",
        "gb" | "us" | "en" => "en",
        "cn" | "tw" | "hk" | "zh" => "zh",
        "kr" | "ko" => "ko",
        "fr" => "fr",
        "it" => "it",
        "pt" | "br" => "pt",
        "es" | "mx" => "es",
        "de" => "de",
        "ru" => "ru",
        _ => "",
    }
    .to_string()
}

fn is_iso_date(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{gallery_document, gallery_list};

    fn doc(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn maps_a_gallery() {
        let g = gallery_document(&doc(include_str!("../testdata/api-gallery-18063.json"))).unwrap();
        let json =
            serde_json::to_value(map_gallery(&g, "https://koakuma.moe", "https://koakuma.si"))
                .unwrap();
        assert_eq!(json["providerId"], "18063");
        assert_eq!(json["mediaType"], "comic");
        assert_eq!(json["title"], "[Endo Yoshiki] Giving the Boss the Business");
        assert_eq!(json["authors"], serde_json::json!(["Endo Yoshiki"]));
        assert!(json.get("publisher").is_none());
        assert_eq!(json["publishedDate"], "2026-08-04");
        assert_eq!(json["publishedYear"], "2026");
        assert_eq!(json["languageCode"], "en");
        assert_eq!(json["pages"], 74);
        assert_eq!(json["genres"], serde_json::json!(["Doujinshi"]));
        assert_eq!(json["url"], "https://koakuma.moe/g/18063");
        assert_eq!(
            json["tags"],
            serde_json::json!([
                "female:busty",
                "female:cunnilingus",
                "male:condom",
                "ahegao",
                "big penis",
                "blowjob",
                "nakadashi",
                "pantyhose",
                "pubic hair",
                "stockings",
                "category:doujinshi"
            ])
        );
    }

    #[test]
    fn reads_circle_and_artist_and_fills_paths() {
        let list = gallery_list(&doc(include_str!("../testdata/api-search-many.json"))).unwrap();
        let book = map_gallery(&list[1], "https://koakuma.moe", "https://koakuma.si");
        assert_eq!(book.authors, ["Some Artist"]);
        assert_eq!(book.publisher, "Some Circle");
        assert_eq!(book.language_code, "ja");
        assert_eq!(book.cover, "https://koakuma.si/covers/900001.webp");
        let bare = map_gallery(&list[2], "https://koakuma.moe", "https://koakuma.moe");
        assert!(bare.authors.is_empty());
        assert_eq!(bare.cover, "");
        assert_eq!(bare.published_date, "");
        assert_eq!(bare.language_code, "");
    }

    #[test]
    fn reads_credits_from_titles() {
        assert_eq!(
            credits("(C101) [Some Circle (Some Artist)] Title [English]"),
            (Some("Some Circle".into()), Some("Some Artist".into()))
        );
        assert_eq!(
            credits("[Endo Yoshiki] Title"),
            (None, Some("Endo Yoshiki".into()))
        );
        assert_eq!(credits("Title [English]"), (None, None));
    }
}
