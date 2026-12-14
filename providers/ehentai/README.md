# E-Hentai provider for BookOrbit

Gallery metadata from [E-Hentai](https://e-hentai.org) and, with your login cookies,
[ExHentai](https://exhentai.org), for [BookOrbit](https://github.com/bookorbit/bookorbit). It is a
port of LANraragi's E-Hentai metadata plugin (`EHentai.pm` 2.6, by Difegue and others, MIT): it
searches the same way and reads the same API, and gives BookOrbit fields instead of only tags.

## Use it

In your BookOrbit `docker-compose.yml` (or the override file):

```yaml
services:
  ehentai:
    build:
      context: https://github.com/KeePach/bookorbit-mangabaka-modification.git#main:providers/ehentai
      dockerfile: Dockerfile
    image: ehentai-provider:local
    restart: unless-stopped
    ports:
      - "127.0.0.1:8083:8080"
    environment:
      PUBLIC_URL: http://localhost:8083
      EH_IPB_MEMBER_ID: ${EH_IPB_MEMBER_ID:-}
      EH_IPB_PASS_HASH: ${EH_IPB_PASS_HASH:-}
      EH_IGNEOUS: ${EH_IGNEOUS:-}
```

and in the `.env` file next to it, the cookies of a browser signed in to E-Hentai (browser
developer tools, **Storage/Application > Cookies > e-hentai.org**, and `igneous` from
**exhentai.org**):

```
EH_IPB_MEMBER_ID=1234567
EH_IPB_PASS_HASH=0123456789abcdef0123456789abcdef
EH_IGNEOUS=0123456789abcdef
```

Then `docker compose up -d --build ehentai`, and add the provider in BookOrbit under
**Settings > Metadata > Providers > External providers** with the URL `http://ehentai:8080`.

**E-Hentai or ExHentai:** with `EH_IPB_MEMBER_ID` and `EH_IPB_PASS_HASH` set, every search goes to
exhentai.org, which also lists the galleries E-Hentai hides; records then link to exhentai.org.
Without them it searches e-hentai.org. `USE_EXHENTAI=false` keeps a signed-in provider on
e-hentai.org. If ExHentai answers an empty page (the "sad panda": cookies wrong, expired, or the
account not yet allowed in), searches fail with `502` and the log says so; `igneous` is often the
missing one. The startup line says which site it uses (`site=https://exhentai.org`).

## How it finds a gallery

In this order, which is the plugin's, with typed ids first:

1. **A typed id or address.** In BookOrbit's metadata search box, or in the book's **E-Hentai**
   field under **Provider IDs**, any of these finds that gallery straight away:
   `1234567_0a1b2c3d4e` (the provider's own id), `1234567/0a1b2c3d4e`, a gallery address on either
   site, or just the gallery number `1234567` (its token is read with a `gid:` search; a number no
   gallery has is searched as a title instead). This replaces the plugin's one-shot URL argument,
   and the stored id replaces its `source:` tag.
2. **The gallery number in the title**, `[1234567]`, when `SEARCH_GID=true` (off by default, as in
   the plugin). Unlike the plugin, the result must be that gallery, so a `[2019]` in a title does
   not pick a random gallery.
3. **The title in quotes**, with E-Hentai's default filters for language, uploader and tags turned
   off, plus `artist:"<BookOrbit's first author>"` when the name is plain ASCII, plus
   `language:<SEARCH_LANGUAGE>` when set, plus expunged galleries when `EXPUNGED_ONLY=true`.
4. **The same without the artist**, when the artist search found nothing (the plugin stopped at 3).

Up to `limit` galleries (5 by default, at most 25) come back in E-Hentai's order, all read with one
API call. The plugin's reverse image search by cover hash is not ported: BookOrbit sends a provider
the title and author, never the cover.

## Mapping

| BookOrbit | From the API (`gdata`, namespaced tags) |
|---|---|
| Title | `title` (English or romanized); `title_jpn` when `ORIGINAL_TITLE=true` and the gallery has one. HTML entities decoded |
| Authors | `artist:` tags, else `group:` tags, with each word capitalized (`artist:sample artist` → `Sample Artist`) |
| Publisher | The first `group:` tag (the circle) |
| Genres | The category: `Doujinshi`, `Manga`, `Artist CG`, `Game CG`, `Western`, `Non-H`, `Image Set`, `Cosplay`, `Misc` |
| Tags | Every tag as E-Hentai writes it (`parody:original`, `female:…`, `other:full color`), plus `category:doujinshi` like the plugin; `uploader:<name>` and `timestamp:<unix time>` too when `ADDITIONAL_TAGS=true` |
| Language | The first `language:` tag that names a language (`translated`, `rewrite`, `speechless` skipped), as a code (`en`, `ja`, `zh`, …) |
| Published date / year | `posted`, in UTC |
| Page count | `filecount` |
| Rating | `rating` (0-5) |
| Cover | `thumb`, E-Hentai's small (about 250 px) thumbnail. An ExHentai thumbnail is read from E-Hentai's public image host instead, which BookOrbit can download without the login |
| Media type | `comic` |
| Id | `<gid>_<token>` |

## Settings

| Variable | Default | |
|---|---|---|
| `EH_IPB_MEMBER_ID`, `EH_IPB_PASS_HASH` | unset | The login cookies. Both set: ExHentai (see above). Sent with search pages, never with the API |
| `EH_IGNEOUS`, `EH_STAR` | unset | Sent with them when set. ExHentai usually needs `igneous` |
| `USE_EXHENTAI` | on when signed in | `false` searches e-hentai.org even when signed in |
| `SEARCH_LANGUAGE` | unset | The plugin's "forced language", added as `language:<this>` (`english`). Japanese does not work, as in the plugin |
| `SEARCH_GID` | `false` | Search the `[number]` in a title first |
| `ORIGINAL_TITLE` | `false` | The original-script title when there is one |
| `ADDITIONAL_TAGS` | `false` | `uploader:` and `timestamp:` tags |
| `EXPUNGED_ONLY` | `false` | The plugin's "search only expunged galleries" (`f_sh=on`) |
| `PUBLIC_URL` | unset | Where a browser reaches this provider (`http://localhost:8083` above). When set, BookOrbit shows each E-Hentai id as a link that opens the gallery |
| `REQUEST_INTERVAL_MS` | `3000` | Gap between search pages |
| `API_INTERVAL_MS` | `1000` | Gap between API calls |
| `CACHE_MINUTES` | `60` | How long an API record is kept, so a lookup after a search costs nothing |
| `AUTH_TOKEN` | unset | When set, `/search` and `/book/{id}` require this exact `Authorization` header |
| `PORT` | `8080` | |
| `USER_AGENT` | `bookorbit-ehentai-provider/<version>` | |
| `EHENTAI_URL` / `EHENTAI_API_URL` | the site / `https://api.e-hentai.org/api.php` | For tests |

**Going easy on E-Hentai.** It bans an address that loads pages too fast. A search is one search
page and one API call (two or three pages when a number or the artist search finds nothing), and
BookOrbit is told to send one search at a time. When E-Hentai warns "You are opening pages too
fast", search pages stop for 30 seconds (the plugin slept 15-50 seconds). When it has banned the
address, the provider stops asking until the ban ends. In both cases BookOrbit gets `429` with
`Retry-After`, and so does any caller that would wait more than 15 seconds for its turn.

## Endpoints

| Route | |
|---|---|
| `GET /provider/info` | Key `ehentai`, media `comic`, lookup |
| `GET /search?query=&author=&mediaType=&limit=` | `limit` defaults to 5, at most 25. Audiobooks get no matches |
| `GET /book/{id}` | An id, gallery address or gallery number |
| `GET /open/{id}` | Redirects a browser to the gallery (no token needed) |

Status codes: `400` no query, `401` bad token, `404` unknown id, `429` with `Retry-After` when
E-Hentai throttles or bans, `502` when it fails or ExHentai refuses the login.

## What it sends where

The book's title and first author go to e-hentai.org or exhentai.org as a search, with the login
cookies when set. Gallery numbers and tokens go to api.e-hentai.org. Nothing else, and the titles
are not logged.

## Working on it

- Bump `VERSION` in `src/main.rs` whenever you change behavior: BookOrbit caches answers per
  provider version. Use BookOrbit's **Search fresh** after a change.
- The fixtures in `testdata/` are hand-written in the shape of E-Hentai's search pages (Compact and
  Thumbnail modes), its ban and warning notices and its `gdata` API answer, with made-up galleries.
  They were not captured from the live site.

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

## About this fork

This provider is part of a personal fork (KeePach/bookorbit-mangabaka-modification) and is not
published as an image; build it from GitHub as above.

> **Everything in this fork is provided "as is", without warranty of any kind, and no support is
> given.** Problems with it must not be reported to LANraragi, to E-Hentai, or to the upstream
> BookOrbit projects.
