# ZOLTAN session status

Last updated: 2026-12-17

## Where the work stands

- Plan: `build.md` (top to bottom, one step per commit, each step gated by its check).
- Spec: `project.md`.
- Done and committed: Phase 0 (0.1-0.6), Phase 1 (1.1-1.5), Phase 2 (2.1-2.4), Phase 3 (3.1-3.5),
  Phase 4 (4.1-4.8, commit `ac53882`), Phase 4 wiring (commands + Downloads pane),
  Phase 5.1 and 5.3 (Post pane and `<video>` player).
- Not done: Phase 5.2 (HLS via a JS player; no hls.js bundled), Phase 6 (IPS webview path),
  Phase 7 (gallery path), Phase 8 (registry maintenance), Phase 9 (hardening and packaging).
- Worktree: only `Read.txt` modified (on purpose) after the latest commit.

## Demo

- `demo/zoltan-ui-demo.html`: single-file UI/UX demo with mock data (no network). Shows the
  three panes (Browse grid with virtual rows and reject badges, Post pane with player mock,
  formats and inline images, Downloads queue with progress, pause, resume, cancel, and failure
  reasons), crawl progress line, elapsed timer, filter badge toggle and Esc cancel.
  JavaScript syntax checked with Node; not opened in a browser yet.

## Commits (newest first)

| Commit | Step |
| --- | --- |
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
    and resolves again. Errors map to `extractor outdated` / `blocked by Cloudflare`.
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

## Checks seen so far

- Unit tests: 59 passed, 0 failed, 2 ignored (live fsiblog, live local download) after the
  wiring, 0 warnings.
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
  `streamfile.net`, which bundled yt-dlp rejects as "Unsupported URL".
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
- Phase 2 and Post/Downloads UI were never opened in the real window.
- The fsiblog registry block is the only site block. IPS and other family blocks were not invented.

## Next steps

1. Open the app window and check Browse, Post, Downloads by eye; fix layout faults.
2. Phase 5.2: bundle a small HLS player or document that mp4 only is supported.
3. Phase 6: webview with persistent profile, CF challenge wait/retry, capture.js, cookie jar
   export for yt-dlp, spoiler clicker, attribution, topic pagination (needs IPS registry block).
4. Phase 7: gallery image-set capture and native fetch download with `PartFile` + filters.
5. Phase 8 and 9: registry hot reload, drift warning, yt-dlp update, family fallback, restart
   recovery for queue and crawl, failure taxonomy on every surface, disk-low pause/resume,
   packaging and README.

## Notes for the next session

- Stale `cargo`/`zoltan_lib` processes from killed test runs can lock
  `target/debug/deps/zoltan_lib-*.exe` and cause LNK1104. Stop them before a test run.
- Background shells with `&` hang the command tool. Use `process {action:"start"}` and poll logs.
- Tests take 1-4 minutes (linking is slow). Build after UI asset changes takes about 1-2 minutes.
- `Read.txt` stays modified and uncommitted on purpose.
