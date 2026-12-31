# PROJECT.md — ZOLTAN

Desktop browser and downloader for desi MMS forums and video tubes.
Status: pre-implementation. Target: v1, single-user, local-only.

---

## 1. What this is

ZOLTAN is a desktop application for browsing a fixed, curated set of Indian/desi
adult forums and video tubes, and downloading the media on them without the ads,
popunders, redirects, and broken players the sites themselves ship.

It is an **alternative front-end**, not a search engine. It browses the real
sites, extracts the real payload, and hands it to a real downloader.

Core loop: open a site → see a poster grid → open a post → play it or download it.

## 2. Non-goals (v1)

- No web search engines (Bing, Yandex, Google). No cross-site search.
- No CLIP, no face matching, no performer embeddings.
- No `.svlt` packages, no encryption, no sharing.
- No server, no account, no cloud sync.
- No settings screen beyond a filter toggle and an update button.
- No mobile, no browser extension.

## 3. Supported site classes

Three classes, distinguished in the registry. Each has its own path.

| Class | Example | Listing | Post page | Payload | Needs webview |
|---|---|---|---|---|---|
| `wp_tube` | fsiblog.dog | `/page/{n}/`, 18 cards | `/slug/` + iframe embed | Video via embed host | No — plain HTTP |
| `ips` | dropmms.com, masaladesi1.com | `/topic/{id}-{slug}/page/{N}/` | attachment + embed | Video and image sets | Yes — Cloudflare |
| `gallery` | sexsagar.com | `/page/{n}/` | image set | Images | Sometimes |

`wp_tube` is the primary path and the v1 build target. `ips` and `gallery` follow.

## 4. Architecture

Tauri v2 + Rust. SQLite for state. Two sidecars: **yt-dlp** and **ffmpeg**.

- **Transport** — plain `reqwest` for `wp_tube` and `gallery`. Embedded webview with a
  persistent profile only for `ips` and Cloudflare-protected domains. Webview carries
  the CF pass and the login; all bytes are fetched natively with the exported cookie
  jar and a source `Referer`.
- **Capture** — for webview sites, an injected content script posts candidate URLs and
  metadata to the Rust side. For plain HTTP sites, the HTML is parsed directly.
- **Resolve** — post page → embed `src` → host match → `yt-dlp --dump-json` for the
  direct stream and format list. Cached with a TTL.
- **Download** — yt-dlp subprocess with `--referer` and cookie jar, `--no-playlist`,
  `-c`, progress parsed from stdout.
- **Verify** — `ffprobe` duration against expected metadata before marking complete.

Nothing proxies video bytes through the webview.

## 5. Registry

`registry/sites.toml`. One block per domain family.

```toml
[[site]]
name = "fsiblog"
family = ["fsiblog.dog", "fsiblog.com"]
platform = "wp_tube"
content_type = "video"
listing = "/page/{n}/"
card_sel = "article.loop-video, div.video-item"
poster_attr = ["img[data-src]", "img[src]"]
post_sel = "a[href]"
pagination = "a.next, a[rel=next]"
spoiler_sel = ""
thumb_rule = "none"
requires_webview = false
enabled = true
```

`thumb_rule` is `strip_suffix` for IPS (`name_thumb.jpg` → `name.jpg`) or `none`.
Family members are tried in order on DNS or CF failure. The TLD that served is logged
on every asset.

## 6. Discovery and pagination

- Entry: a site's listing root, or a pasted URL within a registered family.
- Pagination follows the registry selector, or `/page/{n}/` substitution.
- Abort on: 50 pages, 1,000 assets, missing next control, or **three consecutive
  pages yielding zero new URLs** (loop guard).
- One request at a time per host. Global bucket 250 ms per host, 2 hosts in parallel.

## 7. Capture

Per listing card: `poster_url`, `post_url`, `title`, `duration`, `views`, `rating`,
`host`, `source_page`. Poster taken from `data-src` before `src`.

Inside a post: inline images and attachment URLs. IPS thumbs stripped via `thumb_rule`
before capture, then HEAD-verified; fall back to the lightbox URL on 404.

Spoilers (IPS): click `[data-role="spoilerToggle"]` / `.ipsSpoiler` after
`scrollIntoView`, batched via `evaluateAll`.

Attribution (IPS): `a[href*="/profile/"]` → `post_author`, `time[datetime]` →
`post_ts`. Missing attribution is not fatal.

## 8. Resolve

1. Fetch post HTML (or read from webview).
2. Find the embed: `iframe[src]`, `video[src]`, `.ipsEmbed iframe`.
3. Match host against the embed-host table (Doodstream, Streamtape, Mixdrop, Filemoon,
   Voe, Dood, generic).
4. `yt-dlp --dump-json --referer <post> --cookies <jar> <url>`.
5. Store `direct_url`, `format_id`, `filesize`, `duration`, `expires_at`.

Cache TTL **10 minutes**. Invalidate immediately on a 403 from the CDN. Signed URLs
expire; never reuse a cached resolve across app restarts.

Direct `.mp4` on the page skips yt-dlp entirely.

## 9. Download manager

```
yt-dlp -c --no-playlist --newline --referer <post> --cookies <jar>
       -f "bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/b" -o "<dir>/<slug>.part" <url>
```

- HLS handled by yt-dlp via ffmpeg; no manual segment work.
- **Preflight:** require `filesize × 1.2` free. Hard stop below it.
- **Concurrency:** 2 global, 1 per host.
- **Resume:** yt-dlp `-c`, plus a persisted byte offset for the queue display.
- **Verify:** `ffprobe` duration within ±2 s of `--dump-json` duration. Mismatch →
  `failed` with reason `truncated`.
- **Atomic rename** only after verify passes. Cancel and failure delete `.part`.
- Progress parsed from `[download]  NN.N% of ~X MiB at Y MiB/s ETA Z`.
- On restart, `active` rows with an existing `.part` return to `paused`.

## 10. Player

In-app `<video>` for mp4. HLS via the same resolver plus a JS player, or hand the
resolved URL to the system player. Player and downloader share the resolver and the
cache. Playback never writes to disk.

## 11. Filtering

Deliberately small — these are galleries, nearly everything is wanted.

Reject: avatars, emoji/smilies, site logo, signature images, ad slots, spacer GIFs,
`data:` URIs, SVG, non-image magic bytes, and IAB portrait ratios
(300×600, 320×480, 160×600, 250×300). Minimum short edge **350 px** — lower than an
image tool because forums carry legitimate 600–800 px material.

Rejected cards stay visible and badged with the reason. Never silently removed.

Optional: watermark-coverage score for ranking mirrors of the same set.

## 12. Data model

```sql
sites(id, name, family_json, platform, content_type, enabled)
posts(id, site_id, url, title, duration, views, rating, fetched_at, posted_at, author)
assets(id, post_id, kind, source_url, resolved_url, thumb_url, w, h, state, reason)
downloads(id, asset_id, path, bytes_done, bytes_total, state, reason, started_at, ended_at)
resolves(post_id, direct_url, format_id, filesize, duration, expires_at)
settings(key, value)
```

`assets.state`: `unknown | eligible | rejected`. `downloads.state`:
`queued | active | paused | done | failed | rejected`.

Sidecar `.zoltan.json` written beside the finished file only — never per asset.

## 13. Constants

```
MIN_SHORT_EDGE = 350
MAX_PAGES = 50
MAX_ASSETS = 1000
PER_HOST_DELAY_MS = 250
CONCURRENCY_GLOBAL = 2
CONCURRENCY_PER_HOST = 1
RESOLVE_TTL_S = 600
FREE_SPACE_FACTOR = 1.2
DURATION_TOLERANCE_S = 2
```

## 14. UI

Three panes: `Browse`, `Post`, `Downloads`.

- Browse: poster grid, virtualized, `Page N · M items`, filter toggle, site switcher.
- Post: title, meta, player, format list, Download button, inline images.
- Downloads: queue, per-item progress, pause/resume/cancel, reason on failure.

Esc cancels the crawl, kills the resolver, cleans `.part`. Elapsed timer, no ETA.

## 15. Failure handling

| Failure | Behavior |
|---|---|
| Cloudflare unresolved | `blocked by Cloudflare`, offer retry, do not return zero |
| Extractor broken | `extractor outdated`, offer yt-dlp update |
| Unsupported host | `unsupported host`, no yt-dlp update |
| Signed URL 403 | re-resolve once, then `expired` |
| Selector miss on known site | log + `selector drift`, keep crawling |
| Disk below preflight | `insufficient space`, pause queue |
| Truncated file | `failed: truncated`, delete `.part` |

## 16. Privacy

Local only. Cookie jar and webview profile stored under the app data dir. No telemetry.
Filter lists and registry ship in-repo; no remote config fetch.

## 17. Risks

- **Extractor rotation** — the standing cost. One-click yt-dlp update, launch-time check.
- **Selector drift** — a `zero captures on known-good page` warning makes it loud.
- **Disk exhaustion** — preflight plus hard stop.
- **Signed URL expiry** — short TTL, invalidate on 403.
- **Site death** — families go dark; registry pruning is routine maintenance.

## 18. Milestones

1. Skeleton: Tauri shell, SQLite, registry loader, downloads table.
2. `wp_tube` path: listing crawl, poster grid, post parse.
3. Resolve + yt-dlp download + progress + `.part` + verify.
4. Player, resume, free-space preflight.
5. `ips` path: webview, CF, spoilers, `_thumb` strip, attribution.
6. `gallery` path.
7. Registry management, drift warning, yt-dlp update.
8. Hardening: failure UX, cancellation, restart recovery.

v1 is milestone 8. Milestones 1–4 are the whole `wp_tube` product and are shippable
alone.

## 19. Definition of done

- FSIBlog listing crawls 10 pages → 180 poster cards.
- A Doodstream post resolves, plays in-app, and downloads to a verified complete file.
- An HLS post remuxes and verifies.
- Cancel mid-download leaves zero `.part` and a consistent queue.
- Restart resumes a paused download.
- Truncated file is caught by verify and marked `failed`.
- A logged-out CF forum loads and yields a gallery.
- `_thumb` resolves to original on all four IPS test sites.
- No `img.src` in the capture path.

## 20. Test corpus

`fsiblog.dog` (wp_tube), `dropmms.com`, `mmshunt.net`, `mmsbee`, `videmms`,
`masaladesi1.com` (ips), `sexsagar.com` (gallery). Verify liveness at build start —
this class churns.

## 21. Legal

Personal use. `robots.txt` ignored on HTML endpoints; API and ToS endpoints honored.
Leaked and reposted content is normal for this domain — provenance records the source
site, not the origin.