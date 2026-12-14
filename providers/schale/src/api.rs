//! Reading the site's JSON:API documents (`GET /api/v1/galleries`, `GET /api/v1/galleries/{id}`).

use std::collections::HashMap;

use serde_json::Value;

/// A gallery as the API describes it.
#[derive(Debug, Default, Clone)]
pub struct Gallery {
    pub id: u64,
    pub title: String,
    /// Path of the gallery page (`/g/18063`).
    pub path: String,
    /// The cover's address as given: absolute, or a path on the site.
    pub cover: String,
    /// `Doujinshi`, `Manga`, `Artist CG`, `Non-H`, `Cosplay`.
    pub category: String,
    /// The language flag's code (`jp` for Japanese).
    pub flag: String,
    pub pages: Option<u32>,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// The tags the API gives, as `namespace:name`. Only the kinds the account's "Card tags"
    /// setting shows: female, male, mixed, other, tag and location.
    pub tags: Vec<String>,
}

/// The one gallery of a `GalleryDocument`.
pub fn gallery_document(doc: &Value) -> Option<Gallery> {
    gallery(&doc["data"], &tag_index(doc))
}

/// The galleries of a `GalleryListDocument`, in the API's order.
pub fn gallery_list(doc: &Value) -> Option<Vec<Gallery>> {
    let tags = tag_index(doc);
    Some(
        doc["data"]
            .as_array()?
            .iter()
            .filter_map(|item| gallery(item, &tags))
            .collect(),
    )
}

/// The first error's `code` (`age-gate`, `insufficient-scope`), when the document is an error.
pub fn error_code(doc: &Value) -> Option<String> {
    doc["errors"][0]["code"].as_str().map(str::to_string)
}

fn tag_index(doc: &Value) -> HashMap<String, String> {
    doc["included"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|item| item["type"] == "tags")
                .filter_map(|item| {
                    let id = item["id"].as_str()?;
                    let name = item["attributes"]["name"].as_str()?.trim();
                    let namespace = item["attributes"]["namespace"].as_str().unwrap_or_default();
                    let tag = if namespace.is_empty() {
                        name.to_string()
                    } else {
                        format!("{namespace}:{name}")
                    };
                    Some((id.to_string(), tag))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn gallery(item: &Value, tags: &HashMap<String, String>) -> Option<Gallery> {
    if item["type"] != "galleries" {
        return None;
    }
    let id = item["id"].as_str()?.parse().ok()?;
    let a = &item["attributes"];
    let title = a["title"].as_str()?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_string();
    Some(Gallery {
        id,
        title,
        path: text(&a["url"]),
        cover: cover(&a["cover"]),
        category: text(&a["category"]["name"]),
        flag: text(&a["language"]["code"]).to_lowercase(),
        pages: a["pages"].as_u64().map(|n| n as u32).filter(|n| *n > 0),
        date: text(&a["published_at"]).chars().take(10).collect(),
        tags: item["relationships"]["tags"]["data"]
            .as_array()
            .map(|refs| {
                refs.iter()
                    .filter_map(|r| tags.get(r["id"].as_str()?).cloned())
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// The largest picture the cover offers: the highest `2x`/`358w` entry of its `srcset`, else its
/// `url`.
fn cover(cover: &Value) -> String {
    let url = cover["url"].as_str().unwrap_or_default().trim();
    let best = cover["srcset"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .filter_map(|entry| {
            let mut parts = entry.split_whitespace();
            let src = parts.next()?;
            let size = parts
                .next()
                .and_then(|d| d.trim_end_matches(['x', 'w']).parse::<f64>().ok())
                .unwrap_or(1.0);
            Some((size, src))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, src)| src);
    best.unwrap_or(url).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn reads_a_gallery() {
        let g = gallery_document(&doc(include_str!("../testdata/api-gallery-18063.json"))).unwrap();
        assert_eq!(g.id, 18063);
        assert_eq!(g.title, "[Endo Yoshiki] Giving the Boss the Business");
        assert_eq!(g.path, "/g/18063");
        assert_eq!(g.category, "Doujinshi");
        assert_eq!(g.flag, "gb");
        assert_eq!(g.pages, Some(74));
        assert_eq!(g.date, "2026-08-04");
        assert_eq!(
            g.cover,
            "https://s2.ibarakasen.org/data/thumbnails/57/fc/57fc04dcddc8cfd24aec00484b7e4af93199d5622309238379696e101a3ef491-4d7f555e1c871f46.webp"
        );
        assert_eq!(
            g.tags,
            [
                "female:busty",
                "female:cunnilingus",
                "male:condom",
                "tag:ahegao",
                "tag:big penis",
                "tag:blowjob",
                "tag:nakadashi",
                "tag:pantyhose",
                "tag:pubic hair",
                "tag:stockings"
            ]
        );
    }

    #[test]
    fn reads_a_list() {
        let list = gallery_list(&doc(include_str!("../testdata/api-search-many.json"))).unwrap();
        assert_eq!(
            list.iter().map(|g| g.id).collect::<Vec<_>>(),
            [18063, 900001, 900002]
        );
        assert_eq!(list[1].cover, "/covers/900001.webp");
        assert_eq!(list[1].tags, ["female:cunnilingus"]);
        assert_eq!(list[2].cover, "");
        assert_eq!(list[2].flag, "");
        assert_eq!(list[2].date, "");
        assert!(
            gallery_list(&doc(include_str!("../testdata/api-search-none.json")))
                .unwrap()
                .is_empty()
        );
        assert!(gallery_list(&doc(include_str!("../testdata/age-gate.json"))).is_none());
    }

    #[test]
    fn reads_error_codes() {
        assert_eq!(
            error_code(&doc(include_str!("../testdata/age-gate.json"))).as_deref(),
            Some("age-gate")
        );
        assert_eq!(
            error_code(&doc(include_str!("../testdata/api-search-none.json"))),
            None
        );
    }
}
