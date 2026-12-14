//! One API gallery record as a BookOrbit book.

use serde::Serialize;
use serde_json::Value;

use crate::parse::{html_unescape, GalleryRef};

/// A pasted gallery address is accepted as an id too, so the limit leaves room for one.
pub const MAX_ID_LENGTH: usize = 200;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
}

pub struct MapOptions<'a> {
    /// `https://e-hentai.org` or `https://exhentai.org`, for the record's link.
    pub gallery_base: &'a str,
    pub original_title: bool,
    pub additional_tags: bool,
}

pub fn map_gallery(gallery: &Value, options: &MapOptions) -> Option<BookMetadata> {
    let gid = gallery["gid"].as_u64()?;
    let token = gallery["token"].as_str()?.to_string();
    let reference = GalleryRef { gid, token };
    let text = |key: &str| html_unescape(gallery[key].as_str().unwrap_or_default().trim());

    let mut title = if options.original_title {
        text("title_jpn")
    } else {
        String::new()
    };
    if title.is_empty() {
        title = text("title");
    }
    if title.is_empty() {
        return None;
    }

    let tags: Vec<String> = gallery["tags"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|tag| tag.as_str())
                .map(|tag| html_unescape(tag.trim()))
                .filter(|tag| !tag.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let in_namespace = |namespace: &str| -> Vec<String> {
        tags.iter()
            .filter_map(|tag| tag.strip_prefix(namespace)?.strip_prefix(':'))
            .map(str::to_string)
            .collect()
    };

    // E-Hentai keeps names as lowercase tags; a group stands in for a gallery with no artist.
    let artists = in_namespace("artist");
    let groups = in_namespace("group");
    let authors = if artists.is_empty() {
        &groups
    } else {
        &artists
    }
    .iter()
    .map(|name| name_case(name))
    .collect();
    let publisher = groups
        .first()
        .map(|name| name_case(name))
        .unwrap_or_default();

    let category = text("category");
    let mut all_tags = tags.clone();
    if !category.is_empty() {
        all_tags.push(format!("category:{}", category.to_lowercase()));
    }
    let posted = gallery["posted"]
        .as_str()
        .and_then(|s| s.trim().parse::<i64>().ok())
        .or_else(|| gallery["posted"].as_i64());
    if options.additional_tags {
        let uploader = text("uploader");
        if !uploader.is_empty() {
            all_tags.push(format!("uploader:{uploader}"));
        }
        if let Some(posted) = posted {
            all_tags.push(format!("timestamp:{posted}"));
        }
    }
    let published_date = posted.map(utc_date).unwrap_or_default();

    let pages = gallery["filecount"]
        .as_str()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .or_else(|| gallery["filecount"].as_u64().map(|n| n as u32))
        .filter(|n| *n > 0);
    let rating = gallery["rating"]
        .as_str()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .or_else(|| gallery["rating"].as_f64())
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 5.0)
        .map(|r| (r * 100.0).round() / 100.0);

    Some(BookMetadata {
        media_type: "comic",
        provider_id: reference.provider_id(),
        title,
        authors,
        publisher,
        published_year: published_date.get(..4).unwrap_or_default().to_string(),
        published_date,
        language_code: language_code(&in_namespace("language")),
        pages,
        genres: if category.is_empty() {
            Vec::new()
        } else {
            vec![category]
        },
        tags: all_tags,
        cover: cover_url(gallery["thumb"].as_str().unwrap_or_default()),
        rating,
        url: reference.url(options.gallery_base),
    })
}

/// "shindol" -> "Shindol", "the amanoja9" -> "The Amanoja9".
fn name_case(name: &str) -> String {
    name.split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The gallery's language as a code. `translated`, `rewrite` and `speechless` say how, not which.
fn language_code(languages: &[String]) -> String {
    languages
        .iter()
        .filter_map(|language| {
            Some(match language.as_str() {
                "english" => "en",
                "japanese" => "ja",
                "chinese" => "zh",
                "korean" => "ko",
                "spanish" => "es",
                "french" => "fr",
                "german" => "de",
                "italian" => "it",
                "portuguese" => "pt",
                "russian" => "ru",
                "polish" => "pl",
                "thai" => "th",
                "vietnamese" => "vi",
                "indonesian" => "id",
                "dutch" => "nl",
                "hungarian" => "hu",
                "czech" => "cs",
                "slovak" => "sk",
                "turkish" => "tr",
                "arabic" => "ar",
                "hebrew" => "he",
                "persian" => "fa",
                "greek" => "el",
                "ukrainian" => "uk",
                "bulgarian" => "bg",
                "romanian" => "ro",
                "serbian" => "sr",
                "croatian" => "hr",
                "swedish" => "sv",
                "norwegian" => "no",
                "danish" => "da",
                "finnish" => "fi",
                "catalan" => "ca",
                "tagalog" => "tl",
                "malay" => "ms",
                "hindi" => "hi",
                "mongolian" => "mn",
                "latin" => "la",
                "esperanto" => "eo",
                _ => return None,
            })
        })
        .next()
        .unwrap_or_default()
        .to_string()
}

/// The API's thumbnail. ExHentai's own image host needs the login, which BookOrbit does not have
/// when it downloads the cover, so it is read from E-Hentai's public one, which serves the same path.
fn cover_url(thumb: &str) -> String {
    let thumb = thumb.trim();
    if !thumb.starts_with("https://") && !thumb.starts_with("http://") {
        return String::new();
    }
    for host in ["https://s.exhentai.org/", "https://exhentai.org/"] {
        if let Some(path) = thumb.strip_prefix(host) {
            return format!("https://ehgt.org/{path}");
        }
    }
    thumb.to_string()
}

/// A Unix time as `YYYY-MM-DD` in UTC.
fn utc_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<Value> {
        let all: Value = serde_json::from_str(include_str!("../testdata/gdata.json")).unwrap();
        all["gmetadata"].as_array().unwrap().clone()
    }

    fn options(original_title: bool, additional_tags: bool) -> MapOptions<'static> {
        MapOptions {
            gallery_base: "https://exhentai.org",
            original_title,
            additional_tags,
        }
    }

    #[test]
    fn maps_a_gallery_into_bookorbit_fields() {
        let book = map_gallery(&fixture()[0], &options(false, false)).unwrap();
        let json = serde_json::to_value(&book).unwrap();
        assert_eq!(json["providerId"], "1234567_0a1b2c3d4e");
        assert_eq!(json["mediaType"], "comic");
        assert_eq!(
            json["title"],
            "(C101) [Example Circle (Sample Artist)] Tom & Jerry's Summer [English]"
        );
        assert_eq!(json["authors"], serde_json::json!(["Sample Artist"]));
        assert_eq!(json["publisher"], "Example Circle");
        assert_eq!(json["publishedDate"], "2023-01-02");
        assert_eq!(json["publishedYear"], "2023");
        assert_eq!(json["languageCode"], "en");
        assert_eq!(json["pages"], 24);
        assert_eq!(json["genres"], serde_json::json!(["Doujinshi"]));
        assert_eq!(json["rating"], 4.62);
        assert_eq!(json["url"], "https://exhentai.org/g/1234567/0a1b2c3d4e/");
        assert_eq!(json["cover"], "https://ehgt.org/w/01/234/56789-abcdef.webp");
        let tags: Vec<&str> = json["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap())
            .collect();
        assert_eq!(
            tags,
            [
                "parody:original",
                "group:example circle",
                "artist:sample artist",
                "language:english",
                "language:translated",
                "other:full color",
                "category:doujinshi"
            ]
        );
    }

    #[test]
    fn follows_the_plugin_options() {
        let book = map_gallery(&fixture()[0], &options(true, true)).unwrap();
        assert_eq!(
            book.title,
            "(C101) [見本サークル (見本作家)] トムとジェリーの夏 [英訳]"
        );
        assert!(book.tags.contains(&"uploader:Uploader Name".to_string()));
        assert!(book.tags.contains(&"timestamp:1672688400".to_string()));
        // No original title: the main one.
        let second = map_gallery(&fixture()[1], &options(true, false)).unwrap();
        assert_eq!(second.title, "Another Example Manga");
    }

    #[test]
    fn a_group_stands_in_for_a_missing_artist() {
        let book = map_gallery(&fixture()[1], &options(false, false)).unwrap();
        assert_eq!(book.authors, ["Some Group"]);
        assert_eq!(book.language_code, "ja");
        assert_eq!(book.cover, "https://ehgt.org/w/02/345/67890-bcdef0.webp");
    }

    #[test]
    fn writes_dates_and_names() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(utc_date(1_672_688_400), "2023-01-02");
        assert_eq!(name_case("the amanoja9"), "The Amanoja9");
    }
}
