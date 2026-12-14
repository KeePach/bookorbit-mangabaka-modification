//! The Schale Network sites this provider uses. **Edit these two lists to add, drop or reorder a
//! mirror**, then rebuild the provider (`docker compose build --no-cache schale` and
//! `docker compose up -d schale`). Write host names only: lower case, no `https://`, no `/`.

/// The current sites, in the order they are tried. Pages are read from the first one that answers;
/// one that fails (down, Cloudflare check, error page) is skipped for a few minutes and the next
/// one is tried. Links on any of them are understood, and records link to the first one.
pub const MIRRORS: &[&str] = &["koakuma.moe", "koakuma.si"];

/// Earlier homes of Schale Network. Their links (`/g/<id>/<key>`) used other gallery numbers, so a
/// link on one of these is looked up with the current site's search (which finds galleries by
/// their source address) instead of by its number. Nothing is ever fetched from these hosts.
pub const OLD_SITES: &[&str] = &[
    "schale.network",
    "anchira.moe",
    "schale.xyz",
    "niyaniya.moe",
    "shupogaki.moe",
    "koharu.to",
    "luscious.homes",
];
