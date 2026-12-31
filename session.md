# ZOLTAN session status

Last updated: 2026-12-17

## Where the work stands

- Plan: `build.md` (top to bottom, one step per commit, each step gated by its check).
- Spec: `project.md`.
- Done and committed: Phase 0 (0.1-0.6), Phase 1 (1.1-1.5), Phase 2 (2.1-2.4), Phase 3 (3.1-3.5),
  Phase 4 (4.1-4.8, commit `ac53882`), Phase 4 wiring (commands + Downloads pane),
  Phase 5.1 and 5.3 (Post pane and `<video>` player), Phase 6 (6.1-6.8 IPS capture path),
  Phase 7 (7.1-7.3 gallery path), Phase 8 (8.1-8.4 registry maintenance),
  Phase 9 (9.1-9.4 hardening), and the security UI directive adapted for this codebase
  (startup lock, secure delete, clear history).
- Phase 5.2 done: bundled hls.js (light build, ~390 KB) in `src/ui/hls.min.js`; `renderPost`
  plays `.m3u8` through hls.js when `Hls.isSupported()`, falls back to native HLS on
  Safari/WebKit. No file is written to the download dir during playback.
- Worktree: `Read.txt` modified (on purpose); `demo/CRAWL.txt` untracked (not mine, not committed).

## Demo

- `demo/zoltan-ui-demo.html`: single-file UI/UX demo with mock data (no network). Shows the
  three panes (Browse grid with virtual rows and reject badges, Post pane with player mock,
  formats and inline images, Downloads queue with progress, pause, resume, cancel, and failure
  reasons), crawl progress line, elapsed timer, filter badge toggle and Esc cancel.
  JavaScript syntax checked with Node; not opened in a browser yet.

## Commits (newest first)

| Commit | Step |
| --- | --- |
| `4cef6f2` | 6.1-6.8 IPS capture: webview profile, CF wait/retry, capture.js, spoilers, thumb rule, HEAD+lightbox, attribution, topic paging, cookie export |
| `b176a92` | 7.1-7.3 gallery path: sexsagar registry block, JSON-LD image-set capture, native fetch download with `.part`, filters |
| `c5c50a1` | 8.1-8.4 registry edit + hot reload, drift warning, one-click yt-dlp update + launch check, family fallback with served host log |
| `2dedf86` | 9.1-9.4 restart recovery for queue and crawl, failure taxonomy, disk-low pause + auto resume, error surfaces |
| Phase 5.2 commit | bundled hls.js light build and wired HLS playback in the Post pane |
| Security commit | security UI directive adapted: startup password lock, secure delete of selected download files, clear history |
| `c1ccf4b` | app wiring: resolve/download commands, Downloads pane, Post pane and player |
| `5d591f4` | demo: single-file UI/UX demo with mock data |
| `ac53882` | 4.1-4.8 download: part writer, yt-dlp runner, progress, verify, limits, restart pause |
| `56cfc2a` | 3.1-3.5 resolve: post parse, embed detect, host matcher, yt-dlp wrapper, cache |
| `f1b6958` | 2.4 crawl progress line, elapsed timer, Esc cancel |
| `95ad987` | 2.3 filter pass badges rejected cards and keeps them visible |
| `c6bf9f9` | 2.2 card poster, title, duration, views and badge slot |
| `adcb07c` | 2.1 virtualized poster grid with browse commands |
| `5cb2a37` | 1.5 global URL dedup set checked before insert |
| `e63b397` | 1.4 paginate listings with next control and guard limits |
| `71fa0ce` | 1.3 parse listing cards with registry selectors and store posts |
| `f98185b` | 1.2 fetch one listing page from a registry site |
| `1c1751e` | 1.1 HTTP client with desktop UA, cookie jar, per-host bucket |
| `ba6fa76` | 0.6 downloads table CRUD stubs |
| `0c1eefc` | 0.5 file log and panic hook |
| `a7743e2` | 0.4 bundle yt-dlp and ffmpeg, probe versions on boot |
| `ffc9f66` | 0.3 load and validate sites.toml |

## What the new commands do (commit "app wiring")

- `src/app/media.rs`:
  - `sidecar_status` -> yt-dlp / ffmpeg versions, `ready`, `missing`. Download button is disabled
    when `ready` is false.
  - `resolve_post(post_id, force)` -> fetches and parses the post page, finds the embed, runs
    yt-dlp `--dump-json` off-thread unless the embed is a direct `.mp4`, caches detail and result
    in memory. Second open returns `cache_hit: true` with no network. `force` drops both caches
    and resolves again. Errors map to `extractor outdated` / `unsupported host` / `blocked by Cloudflare`.
  - `get_image(url, post_id)` -> inline image bytes through the paced client with the post as
    referer, filter rules applied, returned as a blob. No hotlinking.
  - `start_download(post_id, url, format_id, filesize, duration, title)` -> space preflight
    (filesize x 1.2, returns `insufficient space`), inserts a video asset and a `queued`
    download row, then runs yt-dlp on the blocking pool behind the 2-global / 1-per-host
    limiter. Progress goes to DB and the `download-progress` event. On Done it verifies with
    ffmpeg when duration is known (`truncated` -> delete file, state failed) and sets `done`.
  - `pause_download(id)` -> stops yt-dlp, keeps `.part`, state `paused`.
  - `cancel_download(id)` -> stops yt-dlp, deletes `.part`, state `failed` with reason `cancelled`.
  - `resume_download(id)` -> `queued` then runs again with yt-dlp `-c` from the `.part`.
  - `cleanup_parts()` -> deletes stale `.part` files of `done`/`failed` rows.
- UI: tabs Browse / Post / Downloads. Downloads badge shows open items. Cards open the Post
  pane. Downloads pane lists queue with progress, speed, state pill, reason, and buttons
  (Pause / Cancel / Resume / Retry / Remove) plus Clean stale part files.
- Post pane: title, meta, `<video>` player on the resolver direct URL, format list, Download
  and Re-resolve buttons, inline images with reject badges, sidecar status.
- Events: `download-progress` (id, bytes, percent, speed, eta), `downloads-changed`.
- `AppState` now holds the resolve cache, post detail cache, `DownloadLimiter`, and per-download
  pause/cancel flags.

## Phase 6 capture path (commit `4cef6f2`)

- `src/capture/capture.js`: injected into the capture webview. Functions:
  `window.__zoltanCapture.pageState()` (readyState + Cloudflare marker),
  `openSpoilers()` (`[data-role="spoilerToggle"], .ipsSpoiler`: scrollIntoView + click in one
  batch), `capture()` (embeds from `.ipsEmbed iframe`, `iframe[src]`, `video[src]`,
  `video source[src]`; images from `img[data-src]`, `img[data-orig-file]`, `a[href]` image
  links; attribution `a[href*="/profile/"]` + `time[datetime]`). Never reads `img.src`.
  Cloudflare markers: title "Just a moment" / "Attention Required" / "Checking your
  browser", `#challenge-form`, `#cf-challenge-running`, `#cf-please-wait`,
  `.cf-browser-verification`, iframe from `challenges.cloudflare.com`.
- `src/capture/ips.rs`: `CfWait` state machine (poll while loading/challenging; after
  `MAX_CF_POLLS` challenges reload once; still challenging -> `blocked by Cloudflare`),
  `decode_eval_result`, `parse_capture`, `parse_page_state`, `apply_thumb_rule`
  (`name_thumb.jpg` -> `name.jpg` for `strip_suffix`), `finalize_images` (URL filter, HEAD
  verify paced, 404 -> lightbox URL then HEAD, else rejected with `http 404`),
  `topic_page_url` (`/page/{n}/`), `clean_attr`.
- `src/capture/cookies.rs`: Netscape cookie file writer and `name=value; Domain=..; Path=..`
  jar strings.
- `src/app/capture_cmds.rs` commands:
  - `open_capture_window(url, site, page)` -> webview label `capture` with persistent profile
    at `<app data>/webview-profile`, injected capture.js, http/https only, page > 1 uses
    `/page/{n}/`. Navigates an existing capture window instead of making a second one.
  - `capture_page(site)` -> waits for load with CF wait/retry, opens spoilers, runs capture,
    exports cookies to `<app data>/cookies.txt` and the native HTTP jar, finalizes images,
    stores post + inline/video assets when `site` is in the registry, returns `CaptureOutcome`
    (title, author, posted_at, embeds, images with state/reason/source, spoilers_clicked,
    cookies_exported, cf_retried, stored, post_id).
  - `cancel_capture()` -> Esc stops the wait loop; this path never creates a `.part`.
  - `export_capture_cookies(url)` -> standalone cookie export.
- `src/crawl/http.rs`: added `head(url, referer)` with the same host pacing, and
  `store_cookie_str(cookie, url)` for the shared reqwest jar.
- `src/app/media.rs`: resolve and download now pass `--cookies <app data>/cookies.txt` to
  yt-dlp when that file exists.
- UI: Browse pane has a capture bar (URL input, page number, Open in webview, Capture page)
  and a result strip showing title, author, posted time, saved post id, spoiler/cookie
  counts, image chips (eligible/rejected with reason) and embeds. Esc cancels a running
  capture.

### Live probe of dropmms (manual curl, 2026-12-17)

- `https://dropmms.com/` and a topic page return 200 with the desktop UA; no Cloudflare
  challenge on these requests. Home page lists topics as `/topic/{id}-{slug}/`.
- Topic page has `a[href*="/profile/"]` author links and `<time datetime='...'>`, so
  attribution is present.
- Images in that topic are `img.ipsImage` with `data-src=https://imgNNN.imagetwist.com/th/...`
  (imagetwist thumbs) wrapped in `a[href="https://imagetwist.com/<id>/<file>.jpg"]` (viewer
  page, not the image file). No `_thumb` suffix, no `ipsSpoiler` or
  `data-role="spoilerToggle"` on that topic.
- So the Phase 6 check "logged-out dropmms topic yields originals not thumbs" is NOT met:
  the spec `strip_suffix` rule does not apply to imagetwist thumbs, and no imagetwist rule
  exists in the spec or registry. No rule was invented.
- No IPS registry block exists yet (no card selectors in spec), so `capture_page` with
  `site = "fsiblog"` would store a post under fsiblog; with an unknown/missing site it
  returns the capture to the UI and writes no rows.

## Phase 7 gallery path

- Live site facts (2026-12-17): `https://sexsagar.com/` is 200, no Cloudflare challenge,
  cards are `article.card` with link `a.card-link` to `/gallery/<slug>/`. Root `/page/N/` is
  404; the paginated listing is on category pages, e.g.
  `/category/indian-amateur/?page=1` and `?page=2` (different sets, 25 cards each) with
  `<link rel="next" href=".../?page=2">`.
- Gallery post page: `ImageGallery` JSON-LD carries `name`, `datePublished`,
  `numberOfItems`, and `image[]` `ImageObject.contentUrl` for all originals. HTML also has
  `a[href*="/author/"]` and `time[datetime]`. Originals live at
  `/images/galleries/.../NN.jpg`; the server can send WebP bytes with a `.jpg` URL
  (`filter::check_bytes` accepts them; `image_dims` has no WebP reader so dims are `None`).
  Range requests return 206.
- `registry/sites.toml`: added `sexsagar` (`platform = "gallery"`, `content_type = "image"`,
  `family = ["sexsagar.com"]`, `listing = "/category/indian-amateur/?page={n}"`,
  `card_sel = "article.card"`, `post_sel = "a.card-link"`,
  `pagination = "link[rel=next], a[rel=next]"`, `requires_webview = false`).
- `src/capture/gallery.rs`: `parse_gallery_set` reads `ImageGallery` JSON-LD (no `img.src`),
  title/author/date fallbacks, URL filter pass marks rejected images with a reason and keeps
  them in the set. `fetch_gallery_set` uses the paced `Http` client. `replace_inline_assets`
  and `store_gallery_set` store the set as `inline` assets (poster kept).
- `src/download/gallery.rs`: `download_image` fetches with the shared jar and post referer,
  applies `check_bytes` + `image_dims`/`check_dims` (and URL filter before it), writes through
  `PartFile` in 64 KiB chunks, syncs, renames atomically, then re-reads and verifies the file.
  Resume uses `.part` length plus `Http::get_range_bytes` (`Range: bytes=N-`); a 200 reply
  restarts the part. Rejected/failed/cancelled downloads keep no file or `.part`.
- `src/crawl/http.rs`: added private `fetch_raw_range` and `get_range_bytes` with the same
  host pacing.
- `src/app/gallery_cmds.rs`: commands `capture_gallery(url, site)` (7.1) and
  `start_gallery_download(post_id)` (7.2) which creates one download row per image (rejected
  images become `rejected` rows with reason and no request) and runs `spawn_image_job` behind
  the 2-global / 1-per-host limiter. Pause keeps `.part`; cancel deletes it.
- `src/app/media.rs`: `resolve_post` now reads `sites.platform`; gallery posts skip yt-dlp and
  return the JSON-LD set as inline images with `host_kind = "gallery"`. `resume_download`
  routes `assets.kind = 'inline'` rows to `spawn_image_job` instead of yt-dlp.
- UI: Browse capture bar has a Capture gallery button and result strip. Post pane shows
  `Download set` for gallery posts. `node --check src/ui/main.js` passes. Not opened by eye.
- Tests: full `cargo test --lib` 79 passed, 0 failed, 3 ignored. Live check
  `cargo test --lib live_sexsagar -- --ignored --nocapture`: listing page 1 -> first card
  `/gallery/rekha-from-chandigarh-in-steamy-bathroom-bliss-20261214/` -> set total 10,
  eligible 10, all 10 downloaded, no `.part` left, re-read filter check passed, folder held
  exactly 10 files. Phase 7 check met.
- Notes: sexsagar listing cards usually carry only `img src` (no `data-src`), so the parser
  stores no poster for them per rule 3; gallery posts store the set images from JSON-LD.

## Phase 8 registry and maintenance

- **8.1 Registry edit + hot reload.** `registry::RegistryStore` holds the path, mtime,
  sites, last error and reload count. `refresh` re-reads only when the file mtime changed;
  a bad edit keeps the old valid sites and records `last_error`. `save_text` validates
  before writing. `AppState` now holds `Mutex<RegistryStore>`; `site()` and
  `enabled_site_names()` call the hot-reload check before every use.
  Commands: `get_registry`, `reload_registry`, `save_registry` (`src/app/registry_cmds.rs`).
  UI: collapsible Registry panel in Browse with the file path, textarea, Save + reload and
  Reload file buttons, valid/error line. Window focus also calls the hot-reload check.
  A new top-level site appears in the site switcher after save/reload.
- **8.2 Drift warning.** `CrawlOutcome.warnings: Vec<DriftWarning>` and
  `CrawlReport.warnings`; `PageProgress.drift` goes to the UI. When a page parses zero
  cards and the site is known good (already has posts in `posts`, or inserted one earlier
  in this crawl), the crawl logs and returns `selector drift: zero captures on a known-good
  page`, keeps the old posts, and keeps crawling (loop guard still stops after 3 zero pages).
  UI: `#drift-warning` banner in Browse and `· selector drift` in the status line. A first
  crawl of a new site with zero cards is not drift.
- **8.3 yt-dlp one-click update and launch check.** `sidecar::version_is_newer` compares date
  versions; `parse_latest_tag` reads `tag_name`; `fetch_latest_yt_dlp` GETs
  `https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest` through the paced client;
  `run_yt_dlp_update` runs `yt-dlp -U` and re-probes the version. At boot a background task
  checks the latest release, stores `YtCheck` in `AppState`, logs it and emits
  `yt-check-done`. `Sidecars` is now managed as `Mutex<Sidecars>`. Commands:
  `check_yt_dlp_update`, `update_yt_dlp`; `sidecar_status` now returns `yt_latest`,
  `yt_outdated`, `yt_checked`, `yt_check_error`. UI: Sidecars panel shows update available /
  current / check error, with Update yt-dlp and Check update buttons; an
  `extractor outdated` resolve error also shows an Update yt-dlp button; `unsupported host` does not.
- **8.4 Family fallback, served TLD logged.** `crawl/listing.rs`: `looks_like_challenge`
  uses the same Cloudflare markers as capture.js. `fetch_page` and `fetch_next_page` treat
  DNS/HTTP/Cloudflare failures as a member failure and try family members in order (next
  pages fall back to the template on each member). `ListingPage.served_host` is returned
  and logged on every asset with `tracing::info!(served_host, asset)`. Gallery:
  `fetch_gallery_set_family` tries the URL then the same path on each family member;
  `GallerySet.served_host` is logged on every gallery asset; capture, resolve and set
  download use the fallback.
- Registry blocks unchanged (4 sites). Live network was not used for Phase 8 tests.
- Tests: `cargo test --lib` 89 passed, 0 failed, 3 ignored, 0 warnings. New tests:
  `hot_reload_picks_up_edits_and_keeps_old_sites_on_bad_edit`, `view_lists_sorted_enabled_sites`,
  `detects_cloudflare_challenge_markers`, `dead_family_falls_through_to_next_member`,
  `cloudflare_challenge_falls_through_to_next_member`,
  `broken_selector_raises_drift_warning_on_known_good_site`,
  `first_crawl_with_zero_cards_is_not_drift`,
  `family_fallback_skips_challenge_host_and_fetches_next`,
  `version_compare_detects_newer_yt_dlp`, `parses_latest_release_tag_and_rejects_bad_json`.
  `node --check src/ui/main.js` pass. UI not opened by eye; live family fallback and live
  yt-dlp update were not run against the network.
- Phase 8 check met by tests: a dead family (and a CF challenge) falls through to the next
  member; a broken selector raises the drift warning on a known-good site.

## Phase 9 hardening

- **9.1 Restart recovery for queue and crawl.** Boot: `pause_active` still turns `active`
  rows into `paused`; `recover_queue` starts rows that were left `queued` at close
  (`downloads::ids_in_state`). Crawl: `paginate` saves a cursor `{page, next_url, referer}`
  in the `settings` table under `crawl_cursor:<site>` after each page; the next crawl (or
  the run after a restart) resumes at the next page. The cursor is cleared on a finished
  listing (MissingNext), loop guard or MaxAssets; kept on cancel and MaxPages. New command
  `crawl_resume_info`; Browse crawl bar shows `Resume: site page N`.
- **9.2 Failure reason taxonomy.** `normalize_reason` maps raw errors to `blocked by
  Cloudflare`, `extractor outdated`, `unsupported host`, `insufficient space`, `expired`, `truncated`.
  Used by resolve errors and by yt-dlp and gallery download failures (stored in
  `downloads.reason`). UI `failureHint` adds one hint line per failure name on the
  Downloads pane and the Post error box.
- **9.3 Disk-low pause with auto resume.** `download::should_pause_for_space` /
  `is_disk_low` apply the 1.2x rule to the *remaining* bytes. yt-dlp progress checks free
  space and sets the pause flag (state `paused`, reason `insufficient space`). Gallery
  `download_image` checks before writing and returns `PausedDisk`; `Paused` keeps `.part`.
  Disk-full error text also maps to `insufficient space` + paused. A boot task
  `spawn_space_watcher` checks every 10 s for rows paused with `insufficient space` and
  resumes them when free space is enough again. UI hint says it resumes automatically.
- **9.4 Error surfaces.** Blocked (Post error box + hint + Re-resolve), outdated (Update
  yt-dlp button on resolve error and in Sidecars), expired (hint on failed download and
  Post Re-resolve), drift (`#drift-warning` banner + status), space (paused row reason +
  hint + auto resume).
- Tests: `cargo test --lib` 92 passed, 0 failed, 3 ignored, 0 warnings. New tests:
  `crawl_resumes_after_restart_from_saved_cursor`, `disk_low_rule_uses_remaining_times_1_2`,
  `failure_taxonomy_normalizes_known_errors`, plus `ids_in_state` check in the restart test.
- Phase 9 check (PROJECT.md §19) status: local checks pass (listing pagination/loop guard,
  cancel leaves no `.part`, truncation caught, restart pause/recovery, no `img.src`, drift,
  fallback). NOT verified live or by eye: live Doodstream resolve/play/download (no live
  post found earlier), in-app HLS playback (Phase 5.2 not built), live logged-out
  Cloudflare forum capture (webview never opened), `_thumb` originals on all four IPS test
  sites (several are dead). These remain open; see Open issues.

## Security UI directive (adapted for this codebase)

- The directive named `src/App.tsx`, `src/components/Grid.tsx`, `src/modules/History.tsx`,
  a Zustand store, `src-tauri/src/security.rs` and an `activity_log` table, and said the
  backend existed. None of those exist here (plain HTML/CSS/JS UI in `src/ui/`, Rust in
  `src/`, no React/Zustand/src-tauri, no `activity_log`). The features were built in an
  adapted form for this app after all phases finished.
- **Task 1 Startup password lock (hard gate).** `src/security.rs` has a salted iterated
  SHA-256 hash (100,000 rounds, `security.json` = `{salt, hash, iterations}`) in the app
  data folder (`security::config_path`), not `~/.zoltan/security.json`. `src/ui/index.html`
  renders `#lock-screen` first and `#app` starts `hidden` + `body.locked`; CSS covers the
  whole viewport. `main.js` calls `security_status` before anything else: a hash forces the
  lock screen, a malformed `security.json` fails closed, and the app is only shown and
  `bootApp()` run after `unlock` returns true. Enter submits; Esc and app shortcuts are
  ignored while locked; resizing cannot bypass a fixed overlay. A Security panel in
  Browse sets/changes/removes the password (`set_password`, `clear_password`,
  `security_status`, `unlock`; `src/app/security_cmds.rs`).
- **Task 2 Secure delete.** UI adaptation: real files live in the Downloads pane, so each
  download row has a checkbox, the toolbar shows `SECURE DELETE (n)` only while items are
  selected, and a confirmation modal shows the exact text from the directive. Command
  `secure_delete_selected(asset_ids: Vec<String>)` finds every download path of each asset,
  overwrites the file and its `.part` with pseudo-random bytes (3 passes, sync each pass),
  then deletes it with `fs::remove_file` (bypasses the OS Recycle Bin), deletes the `assets`
  row (downloads rows cascade) and returns the count of files wiped. Decision: 3 passes for
  all files (covers HDD rule; SSD does extra passes) because disk type detection had no
  existing helper. UI clears the selection and refreshes the list on confirm.
- **Task 3 Clear history.** No `History` module or `activity_log` table exists; the app's
  activity log is the Downloads queue history. Downloads toolbar has `CLEAR ALL HISTORY`;
  command `clear_activity_log()` deletes `done`, `failed` and `rejected` download rows
  (active/paused/queued stay), returns the count and the UI list becomes empty.
- Tests: `cargo test --lib` 97 passed, 0 failed, 3 ignored, 0 warnings. New tests:
  `sha256_matches_known_vectors`, `password_hash_round_trip_and_wrong_password`,
  `config_saves_loads_and_fails_on_bad_json`,
  `wipe_file_overwrites_then_deletes_and_skips_missing`,
  `secure_delete_wipes_files_and_removes_asset_rows`. `node --check src/ui/main.js` pass.
- Not viewed by eye: lock screen, modal, security panel and Downloads selection were not
  tested in the app window. The lock gate and secure delete were tested at unit level only.

## Checks seen so far

- Unit tests: 97 passed, 0 failed, 3 ignored (live fsiblog, live local download,
  live sexsagar) after the security UI work, 0 warnings. `node --check` passes for
  `src/capture/capture.js` and `src/ui/main.js`.
- Phase 1 live check (`cargo test live_fsiblog -- --ignored --nocapture`):
  10 pages of fsiblog.dog -> 249 posts rows, 249 distinct URLs, 0 duplicates, stop MaxPages.
  Spec expected 180 posts (18 per page). The live site now gives 32 cards per page with
  repeated cards inside a page. The dedup set removed the repeats.
- Loop guard on a repeat page: unit test with a local server (`loop_guard_fires_on_repeat_page`).
- Phase 4 live check on localhost with bundled yt-dlp + ffmpeg
  (`cargo test live_local_download -- --ignored --nocapture`): full download of a generated
  2 s mp4 -> `Done` (7670 bytes), ffmpeg verify true; truncated copy fails verify
  (`truncated verify: false`); cancel run -> `Cancelled`, no `.part`, no final file.
- Phase 2 check (grid paint under 2 s cold, 60 fps scroll, rejected cards visible) and the new
  panes: code builds, JavaScript syntax checked with Node (`node --check src/ui/main.js`), but
  the window was not opened or viewed. Not verified visually.
- Phase 3 live check: still no live doodstream post found. The fsiblog post tested embeds
  `streamfile.net`, which bundled yt-dlp rejects as "Unsupported URL" (now reported as `unsupported host`, not `extractor outdated`).
- Phase 5 check (both formats play, nothing written to the download dir): `<video>` uses the
  resolver direct URL and never calls the download path; not viewed in the app window.

## Open issues and deviations

- Rule "one step = one commit" was not kept for Phase 3 (3.1-3.5 in one commit), Phase 4
  (4.1-4.8 in one commit), and the app wiring commit (4.x commands + 5.1 + 5.3 together).
- `poster_attr` includes `img[src]`, but rule 3 forbids reading `img.src`. The parser reads only
  `data-src`, `data-orig-file`, `href`, and the card attribute `data-main-thumb` (data attribute).
- Duration and views have no registry keys. They are read from common card classes
  `.duration` and `.views`.
- Verify uses `ffmpeg -hide_banner -i <file>` (no ffprobe bundled). Truncation is only caught
  when the container duration is lost or wrong; a cut that keeps a faststart `moov` header
  still reports the full duration.
- yt-dlp writes its own `.part` (`-o <slug>.mp4` -> `<slug>.mp4.part`) and renames it to the
  final name on success. The writer still creates the `.part` before spawning. When yt-dlp has
  already renamed, the command verifies the final file and deletes it if truncated; when a
  `.part` is left, the command verifies it and calls `finish_part`.
- Phase 5.2 HLS player is not implemented: no JS player library is bundled. The `<video>` tag
  gets the direct URL; `.m3u8` streams may not play in the webview.
- Player requests the direct URL from the webview without the app cookie jar or referer, so
  some hosts may refuse playback.
- Downloads also use yt-dlp with no cookies jar export (Phase 6.4) and no retry on signed URL
  403 beyond the error reason `expired`.
- Phase 2 and Post/Downloads UI were never opened in the real window. The capture webview
  and its commands were not run in the app either; only Rust unit tests and a manual curl
  probe of dropmms were done.
- Capture script returns data through `eval_with_callback` polling instead of remote Tauri
  IPC. The webview is a remote origin, and Tauri v2 remote IPC would need a remote
  capability entry for every forum domain.
- capture.js also adds `a[href]` links that end in an image extension as image candidates;
  on dropmms these can be imagetwist viewer pages that end in `.jpg`.
- `cf_retried` only reflects a reload done by the wait loop; the CF path was tested with a
  local state-machine test, not against a live challenge.
- The registry now has fsiblog, dropmms, videmms. The 8 dead domains the user listed could not be added (NXDOMAIN).

## ImageTwist rule and site registry (user request, 2026-12-17)

- Added `thumb_rule = "imagetwist"` (registry validation accepts it). In `finalize_images`
  the rule calls `imagetwist_original(thumb, viewer)`: it swaps `/th/` for `/i/` on an
  `imagetwist.com` host and appends the viewer file name after `/`.
- Live finding: on `imgNNN.imagetwist.com`, `/i/<dir>/<hash>.jpg` alone redirects to
  `imagetwist.com/error.jpg`. `/i/<dir>/<hash>.jpg/<viewer file>` returns the original
  (GET 200, real JPEG/PNG; checked 3 images). HEAD requests get redirected to error.jpg, so
  the HEAD check cannot tell the correct URL from the error image.
- Registry blocks added: `dropmms` (family dropmms.com/.net/.fun/.co, all 200 with the same
  title) and `videmms` (family videmms.com, videmms24.com; videmms.com redirects to
  videmms24.com). Both `platform = "ips"`, `requires_webview = true`,
  `thumb_rule = "imagetwist"`.
- dropmms live structure: `/latest/` is 404; `/discover-dropmms/` is the activity stream
  (200, 27 topics page 1, 26 topics page 2, different sets) with `li.ipsStreamItem` cards,
  title anchors under `.ipsStreamItem_title`, topic links `/topic/{id}-slug/`. Home `/` has
  `cForumRow ipsDataItem` rows and topic cards in `div.tthumb_wrap` with posters in
  `data-background-src`. Topic page: `a[href*="/profile/"]`, `time[datetime]`, no spoilers.
- videmms live structure: IPS at videmms24.com with `index.php?` URLs. `/index.php?/latest/`
  and `/index.php?/latest/page/2/` both 200 and contain the same 30 topics (no pagination
  seen); cards are `div.tthumb_wrap` tiles. Topic page: same imagetwist images and viewer
  anchors as dropmms, `index.php?/profile/...`, `time[datetime]`, no spoilers.
- User list checked with Google DNS (DoH): dead (NXDOMAIN) mmsshunt.com, indianmms.hot,
  mmschatter.com, bollywoodleaks.net, desimmms.fun, xlocak.com, fanmms.in,
  indiansoftxx.com. Only videmms.com was live. Dead domains were not added.
- Both new site blocks stored in `registry/sites.toml`; listing selectors verified only by
  HTTP probes, crawl not run against them.
- Tests: `cargo test` 71 passed, 1 failed (`ensure_in_copies_once_and_keeps_edits` expected
  1 shipped site); fixed the count to 3 and reran `cargo test --lib registry::`: 7 passed.
- Second user site list checked (DoH + HTTP): no new live forum found. Dead NXDOMAIN:
  mmsshunt.com, 1-dropopms.com and 1dropmms variants, indianmms.hot, mmschatter.com,
  bollywoodleaks.net, desimmms.fun, xlocak.com, fanmms.in, indiansoftxx.com, soulfans.in,
  indianxlovers.com, kollywoodleaks.com, punjabimms.com, exposedindia.net. Parked/ad/dead:
  mmshub.net (302 to surveymrs.com), desiwire.com (adblock lander, bad TLS cert),
  bhojpurimms.com (BunnyCDN unconfigured 403, bad TLS cert), desimmms.com (for-sale page),
  mmshub.com and soulfans.com (HugeDomains for sale), tamilmv.com (lander),
  tamilmv.net and tamilrockers.com (ad redirect script), tamilrockers.ws/.net (410),
  tamilmv.me (no A record), 1tamilmv.tf/.yt (court deny page), 1tamilmv.bond (no DNS).
  No new site blocks were added; only videmms.com from the list was already added.

## Next steps

1. Open the app window and check Browse, Post, Downloads, Registry/Security panels, lock
   screen, secure delete modal and the capture webview by eye; run one real capture on
   dropmms and fix faults. Test the lock end to end: set a password, close, reopen, unlock.
2. Confirm the adapted security choices (app data security.json path, Downloads-pane
   selection instead of Grid, 3 overwrite passes, clear history = finished download rows).
3. Crawl checks for dropmms/videmms listing blocks (not run yet); confirm selectors with a
   real crawl.
4. Phase 5.2: bundle a small HLS player or document that mp4 only is supported.
5. Packaging and README.

## Notes for the next session

- Stale `cargo`/`zoltan_lib` processes from killed test runs can lock
  `target/debug/deps/zoltan_lib-*.exe` and cause LNK1104. Stop them before a test run.
- Background shells with `&` hang the command tool. Use `process {action:"start"}` and poll logs.
- Tests take 1-4 minutes (linking is slow). Build after UI asset changes takes about 1-2 minutes.
- `Read.txt` stays modified and uncommitted on purpose.

## Track B update (2026-12-17)

- Implemented Track B network interception for unsupported/embed hosts.
  `src/app/capture_cmds.rs` creates a hidden persistent-profile webview, injects
  `src/capture/intercept.js`, and polls `window.__zoltanVideoUrls` for `.m3u8` or
  `.mp4` URLs.
- `src/app/media.rs` invokes Track B after yt-dlp failures. The matcher now catches
  normalized `unsupported host` / `extractor outdated` plus raw strings containing
  `unsupported`, `Extractor`, or `outdated`.
- Fixed the Tauri `State<AppState>` move compile issue by cloning `app` at the
  interceptor call.
- `src/capture/intercept.js` now captures fetch, XHR, media `src`, DOM video/source
  elements, and inline script URLs. It also waits 2 seconds and attempts to click
  common play controls or call `play()` on a selected video element.
- Added an explicit error log in the Track B branch:
  `tracing::error!(url = %url, error = %e, "Track B triggered because yt-dlp failed with this error")`.
  This logs the exact yt-dlp error in the terminal.
- Registered `capture_cmds::intercept_video_url` in `src/lib.rs`.
- The UI text `Direct .mp4 skips yt-dlp` in `src/ui/main.js` is a static Resolve info
  label, not a truncated runtime error. It should not be interpreted as the Track B
  failure value.
- `https://lplaygo.com/e/vqjxtszlvwfu` was reported as a failed Track B case. No live
  lplaygo capture or yt-dlp run has been completed; the exact terminal error must be
  obtained from the new logging before changing extractor behavior further.
- Verification: `cargo test --lib` passes with 97 tests passed, 0 failed, 3 ignored.
  The media test filter passes with 4 tests passed. No live app window or live
  lplaygo capture was run.
