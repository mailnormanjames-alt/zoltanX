# BUILD.md — ZOLTAN

Ordered implementation plan. One step = one commit. Do not start a step until the
previous check is green.

## Rules of the road

1. **Extraction before UI.** No grid until the parser yields real rows.
2. **`.part` before downloads.** No download code until the writer exists.
3. **Never `img.src`.** Always `data-src` / `data-orig-file` / `href`.
4. **Never block the UI on network.** All crawling and resolving is async off-thread.
5. **One request per host.** Bucket is mandatory from the first fetch.
6. **Every step has a check.** A red check stops the line.
7. **Rejections are visible.** Badge them, never remove them.

## Layout

```
src/main.rs                  app/commands.rs  app/state.rs
src/db/                      src/registry/
src/crawl/{http,listing,parse,paginate}.rs
src/resolve/{mod,hosts,cache}.rs
src/download/{writer,runner,progress,verify}.rs
src/capture/capture.js       src/ui/
binaries/yt-dlp  binaries/ffmpeg
registry/sites.toml
```

---

## Phase 0 — Skeleton

- **0.1** `cargo create-tauri-app`, strip demo, set app id `dev.zoltan`.
- **0.2** `src/db/schema.sql` — all tables from PROJECT.md §12. Migration runner on boot.
- **0.3** `src/registry/` — TOML load, validate required keys, fail loud on bad rows.
- **0.4** Bundle yt-dlp + ffmpeg in `binaries/`; probe `--version` on boot; block download UI if missing.
- **0.5** Logging to file under app data; panic hook writes path.
- **0.6** `downloads` table CRUD stubs, no transfers.

**Check:** app boots, registry parses, both sidecars report versions, log file written.

## Phase 1 — HTTP and listing crawl

- **1.1** `crawl/http.rs` — reqwest client, desktop UA, cookie jar, per-host bucket (250 ms), 2-host parallelism.
- **1.2** `crawl/listing.rs` — fetch `/page/{n}/` from a registry site.
- **1.3** `crawl/parse.rs` — card parse per `card_sel`, `poster_attr`, `post_sel`; write `posts` rows.
- **1.4** `crawl/paginate.rs` — next-control follow; abort on 50 pages / 1000 assets / missing next / 3 zero-yield pages.
- **1.5** Global URL dedup set, checked before insert.

**Check:** 10 pages of fsiblog.dog → 180 `posts` rows, zero duplicates, loop guard fires on a repeat page.

## Phase 2 — Poster grid

- **2.1** Virtualized grid component, 180+ cards, no dropped frames.
- **2.2** Card: poster, title, duration, views. Reject badge slot.
- **2.3** Filter pass on capture (PROJECT.md §11) → `assets.state`, badge with reason, keep visible.
- **2.4** Progress line `Page N · M items`, elapsed timer, Esc wiring.

**Check:** grid paints under 2 s cold, scrolls at 60 fps, rejected cards visible and badged.

## Phase 3 — Post view and resolve

- **3.1** Post fetch + parse: title, meta, inline images.
- **3.2** `resolve/hosts.rs` — embed detection for `iframe[src]`, `video[src]`, `.ipsEmbed`.
- **3.3** Host matcher: doodstream, streamtape, mixdrop, filemoon, voe, generic. Direct `.mp4` short-circuits.
- **3.4** yt-dlp `--dump-json` wrapper → `direct_url`, `format_id`, `filesize`, `duration`.
- **3.5** `resolve/cache.rs` — 10 min TTL, drop on CDN 403, never persist across restart.

**Check:** a doodstream post returns a direct URL and format list; second open hits cache; a forced 403 re-resolves.

## Phase 4 — Download manager

- **4.1** `download/writer.rs` — `.part` create, append, atomic rename, delete on cancel/fail.
- **4.2** `download/runner.rs` — yt-dlp with `-c --no-playlist --newline --referer --cookies -f bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/b`.
- **4.3** `download/progress.rs` — parse `[download]  NN.N% of ~X MiB at Y MiB/s ETA Z`.
- **4.4** Free-space preflight, `filesize × 1.2`; pause queue below.
- **4.5** Semaphores: 2 global, 1 per host.
- **4.6** Cancel: SIGTERM, wait, delete `.part`.
- **4.7** Resume: `-c` plus persisted offset; `active` + `.part` → `paused` on restart.
- **4.8** `download/verify.rs` — ffprobe duration within ±2 s, else `failed: truncated` + delete.

**Check:** full download verifies; cancel leaves no `.part`; kill and restart resumes; a truncated file is caught.

## Phase 5 — Player

- **5.1** In-app `<video>` for mp4, shares resolver and cache.
- **5.2** HLS via JS player on the same resolver.
- **5.3** Playback never writes to disk.

**Check:** both formats play; no file appears in the download dir.

## Phase 6 — IPS path

- **6.1** Webview with persistent profile under app data.
- **6.2** CF challenge detection; wait for clear, one retry, then `blocked by Cloudflare`.
- **6.3** `capture.js` — posts candidate URLs + metadata to Rust.
- **6.4** Cookie jar export for native fetch.
- **6.5** Spoiler clicker: `[data-role="spoilerToggle"]` / `.ipsSpoiler` after `scrollIntoView`, batched.
- **6.6** `thumb_rule = strip_suffix`, HEAD verify, lightbox fallback on 404.
- **6.7** Attribution: `a[href*="/profile/"]`, `time[datetime]`.
- **6.8** Topic pagination `/page/{n}/`.

**Check:** logged-out dropmms topic yields originals not thumbs, attribution populated, CF retry works, Esc leaves no `.part`.

## Phase 7 — Gallery path

- **7.1** Image-set capture for `gallery` platform.
- **7.2** Native fetch download with jar + referer, same writer.
- **7.3** Full filter rules apply.

**Check:** a sexsagar set downloads complete and verified.

## Phase 8 — Registry and maintenance

- **8.1** Registry edit + hot reload.
- **8.2** Drift warning: zero captures on a known-good page.
- **8.3** One-click yt-dlp update, launch-time version check.
- **8.4** Family fallback on DNS/CF failure, served TLD logged.

**Check:** a dead family falls through to the next member; a broken selector raises the warning.

## Phase 9 — Hardening

- **9.1** Restart recovery for queue and crawl.
- **9.2** Failure reason taxonomy wired to every surface.
- **9.3** Disk-low pause with resume after space returns.
- **9.4** Error surfaces: blocked, outdated, expired, drift, space.

**Check:** full PROJECT.md §19 definition of done, all items.

---

## Stop conditions

Halt and fix before continuing if: any `img.src` in the capture path, any network call
on the UI thread, any download without `.part`, any rejected card removed from the
grid, or any second concurrent request to the same host.