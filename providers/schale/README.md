# Schale Network provider for BookOrbit

Gallery metadata from Schale Network, now at [Koakuma](https://koakuma.moe), for
[BookOrbit](https://github.com/bookorbit/bookorbit), read through the site's own public API
(`/api/v1`, reference at `/api/docs`). Data from Koakuma; please keep to its
[terms](https://koakuma.moe/terms) and limits. It replaces LANraragi's "Schale Network (HTML
scraper)" plugin (by Prayer), which read gallery pages: the pages are now behind a bot check
(Anubis) that the provider does not try to get past, while the API is open to tools.

## Use it

1. **An API key.** On koakuma.moe: **Settings > API keys**, with the **read** scope (only verified
   members can create keys). Without a key, or with one lacking `read`, the API answers every
   request with its age check.
2. **All card tags.** **Settings > Display > Card tags**: choose the setting that shows all tags.
   The API gives the provider exactly the tags your gallery cards show; a new key's account shows
   only followed tags until this is set.
3. In your BookOrbit `docker-compose.yml` (or the override file):

   ```yaml
   services:
     schale:
       build:
         context: https://github.com/KeePach/bookorbit-mangabaka-modification.git#main:providers/schale
         dockerfile: Dockerfile
       image: schale-provider:local
       container_name: bookorbit-schale
       restart: unless-stopped
       ports:
         - "127.0.0.1:8084:8080"
       environment:
         SCHALE_API_KEY: ${SCHALE_API_KEY:-}
   ```

   and in the `.env` next to it: `SCHALE_API_KEY=<your key>`.
4. `docker compose up -d --build schale`, then in BookOrbit **Settings > Metadata > Providers >
   External providers**, add `http://schale:8080`.

## Mirrors

The sites are listed in [`src/mirrors.rs`](src/mirrors.rs), not in the Compose file:

- `MIRRORS`: the current sites, in the order they are tried (now `koakuma.moe`, then
  `koakuma.si`). A mirror that is down, answers with an error page or shows a bot check is skipped
  for 5 minutes and the next one is used. Links on any of them are understood, and records link to
  the first.
- `OLD_SITES`: earlier homes (`schale.network`, `anchira.moe`, `niyaniya.moe`, …). Their
  `/g/<id>/<key>` links used other gallery numbers, so such a link is looked up with the site's
  search, which finds a gallery by the address it came from. Nothing is fetched from these hosts.

To change them, edit the file, push, then `docker compose build --no-cache schale` and
`docker compose up -d schale`. The startup line lists the mirrors in use.

## How it finds a gallery

1. **A typed number or link.** In BookOrbit's metadata search box, or in the book's **Schale
   Network** field under **Provider IDs**: `18063`, `https://koakuma.moe/g/18063`, a link on any
   mirror, or an old link or the plugin's `SchaleNetwork:/g/<id>/<key>`. A number no gallery has is
   searched as a title.
2. **The site's search**, one call returning every match: first the title without its bracketed
   parts as a phrase plus the artist or circle (`title:"Giving the Boss the Business"
   (artist:"endo yoshiki" OR group:"endo yoshiki")`), with BookOrbit's author when it has one,
   else the name in the title's first brackets; then the phrase alone; then the title as given.
   It stops at the first that finds something. Up to `limit` galleries (5 by default, at most 48),
   best match first.

## Mapping

| BookOrbit | From |
|---|---|
| Title | `title` |
| Authors | The artist in the title's first brackets: `[Circle (Artist)]` or `[Artist]` (the API has no artist field) |
| Publisher | The circle in `[Circle (Artist)]` |
| Genres | The category: `Doujinshi`, `Manga`, `Artist CG`, `Non-H`, `Cosplay` |
| Tags | The API's tags as `namespace:name` (`female:…`, `male:…`, `other:…`), with `tag:` tags written bare like the plugin did, plus `category:doujinshi` |
| Language | The language flag (`jp` → `ja`, `gb` → `en`, …) |
| Published date / year | `published_at`, in UTC |
| Page count | `pages` |
| Cover | The largest picture of `cover` |
| Media type | `comic` |
| Id | The gallery number (`18063`); BookOrbit links it to `https://koakuma.moe/g/18063` |

**What the API does not give**, unlike the gallery page: artist, group, parody, character and
language tags (only female, male, mixed, other, tag and location tags), and the rating.

## Settings

| Variable | Default | |
|---|---|---|
| `SCHALE_API_KEY` | unset | Required in practice (see above). Sent as `Authorization: Bearer` to the mirrors only |
| `SEARCH_LANGUAGE` | unset | Language codes for searches, the API's `filter[lang]` (`en`, or `en,ja`) |
| `REQUEST_INTERVAL_MS` | `500` | Gap between API calls (the site allows 240 a minute with a key) |
| `SEARCH_INTERVAL_MS` | `3500` | Gap between searches. The site allows one every 3 seconds, counted on its own clock, so half a second is left for network delays |
| `CACHE_MINUTES` | `60` | How long a gallery is kept, so a lookup after a search costs nothing |
| `AUTH_TOKEN` | unset | When set, `/search` and `/book/{id}` require this exact `Authorization` header |
| `PORT` | `8080` | |
| `USER_AGENT` | `bookorbit-schale-provider/<version>` | |
| `SCHALE_TEST_URLS` | unset | For tests only: base addresses that replace the mirror list |

A caller that would wait more than 15 seconds for its turn gets `429` with `Retry-After`, and so
does BookOrbit when the site throttles (`429`) or is in maintenance (`503`). The answer's `error`
and the log say which:

- `[provider.fetch] [fail] mirror=... status=429 retryAfter=N ... - the site rate limited the
  request`: the site did. Searches you make on the site with the same account count against the
  same limit.
- `[provider.queue] [fail] queue=search waitSeconds=N - still waiting out the site's rate limit`:
  a later request while that `Retry-After` runs. Only the kind of request the site limited waits
  (searches, or everything).
- `[provider.queue] [fail] ... - too many requests at once; this provider turned one away`: this
  provider did, because more requests were queued than fit in 15 seconds (a search can take three
  wordings, so several books asked at once add up).

## Endpoints

| Route | |
|---|---|
| `GET /provider/info` | Key `schalenetwork`, media `comic`, lookup, a `rateLimit` of one search at a time, `SEARCH_INTERVAL_MS` apart |
| `GET /search?query=&author=&mediaType=&limit=` | `limit` defaults to 5, at most 48. Audiobooks get no matches |
| `GET /book/{id}` | A gallery number or link |

Status codes: `400` no query, `401` bad token, `404` unknown id, `429` with `Retry-After`, `502`
when no mirror answers or the site refuses the key; the log says which (age check, missing
`read` scope, refused key, bot check on a mirror).

## What it sends where

The book's title and first author go to the mirrors as a search, with your API key. Nothing else,
and the titles are not logged.

## Working on it

- Bump `VERSION` in `src/main.rs` whenever you change behavior: BookOrbit caches answers per
  provider version.
- `testdata/age-gate.json` (no key) and `testdata/api-gallery-18063.json` (with a `read` key, all
  card tags shown) are real API answers, captured 2026-12-14. The `api-search-*.json` fixtures are
  built in the same shape; galleries 900001 and 900002 are made up.

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

## About this fork

This provider is part of a personal fork (KeePach/bookorbit-mangabaka-modification) and is not
published as an image; build it from GitHub as above.

> **Everything in this fork is provided "as is", without warranty of any kind, and no support is
> given.** Problems with it must not be reported to LANraragi, to Koakuma / Schale Network, or to
> the upstream BookOrbit projects.
