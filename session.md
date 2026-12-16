# ZOLTAN session status

Last updated: 2026-12-16

## Where the work stands

- Plan: `build.md` (top to bottom, one step per commit, each step gated by its check).
- Spec: `project.md`.
- Done and committed: Phase 0 (0.1-0.6), Phase 1 (1.1-1.5), Phase 2 (2.1-2.4), Phase 3 (3.1-3.5),
  Phase 4 (4.1-4.8, commit `ac53882`).
- Not started: Phase 5 (player and Post pane), Phase 6, Phase 7 (inline gallery / webview capture),
  Phase 8 (hardening), Phase 9 (packaging and README).
- Worktree: only `Read.txt` modified (on purpose) after the Phase 4 commit.

## Demo

- `demo/zoltan-ui-demo.html`: single-file UI/UX demo with mock data (no network). Shows the
  three panes (Browse grid with virtual rows and reject badges, Post pane with player mock,
  formats and inline images, Downloads queue with progress, pause, resume, cancel, and failure
  reasons), crawl progress line, elapsed timer, filter badge toggle and Esc cancel.
  JavaScript syntax checked with Node; not opened in a browser yet.

## Commits (newest first)

| Commit | Step |
| --- | --- |
| `52f686b` | demo: single-file UI/UX demo with mock data |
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

## Checks seen so far

- Unit tests: 56 passed, 1 ignored (live fsiblog test) at commit `ac53882`.
- Build: 0 warnings at commit `ac53882`.
- Phase 1 live check (`cargo test live_fsiblog -- --ignored --nocapture`):
  10 pages of fsiblog.dog -> 249 posts rows, 249 distinct URLs, 0 duplicates, stop MaxPages.
  Spec expected 180 posts (18 per page). The live site now gives 32 cards per page with
  repeated cards inside a page. The dedup set removed the repeats.
- Loop guard on a repeat page: covered by unit test with a local server
  (`loop_guard_fires_on_repeat_page`, stops after 3 zero-yield pages).
- Phase 2 check (grid paint under 2 s cold, 60 fps scroll, rejected cards visible):
  UI code builds, but the window was not opened or viewed. Not verified visually.
- Phase 3 check (doodstream post returns direct URL and format list, cache hit, forced 403 re-resolve):
  unit tests cover the matcher, JSON parse and cache rules. No live doodstream post was found.
  The one live fsiblog post tested embeds `streamfile.net`, and bundled yt-dlp says
  "Unsupported URL" for it.
- Phase 4: committed. Unit tests cover the .part writer (rename, abort, resume offset), yt-dlp
  args, progress parsing, duration parse and +-2 s tolerance, free-space preflight, 1-per-host
  and 2-global limiter, and restart pause. A full live download to `done` with the real
  yt-dlp and ffmpeg was NOT run (no commands/UI to start one yet).

## Open issues and deviations

- Rule "one step = one commit" was not kept for Phase 3 (steps 3.1-3.5 are in one commit).
- `poster_attr` includes `img[src]`, but rule 3 forbids reading `img.src`. The parser reads only
  `data-src`, `data-orig-file`, `href`, and the card attribute `data-main-thumb` (data attribute).
- Duration and views have no registry keys. They are read from common card classes
  `.duration` and `.views`.
- Phase 4 verify uses `ffmpeg -hide_banner -i <file>` to read duration, because only ffmpeg
  (no ffprobe) is bundled.
- Phase 4 has no Tauri commands or UI yet. Downloads cannot be started from the app.
- Phase 4 verify uses ffmpeg -i, not ffprobe (only ffmpeg is bundled).
- Phase 4 is one commit for steps 4.1-4.8, not one commit per step.
- Phase 2 UI was never opened in the real window. Phase 5 Post pane and player do not exist.
- The fsiblog registry block is the only site block. IPS and other family blocks were not invented.

## Next steps

1. Add Tauri commands for resolve (post fetch, yt-dlp resolve, cache) and download
   (start, pause, cancel, resume, verify, cleanup) and a minimal Downloads pane.
2. Phase 5: Post pane and player UI.
3. Phases 6-9: sidecar timeouts and retries, webview capture and inline gallery (needs registry
   blocks for IPS sites), hardening, packaging and README.
4. Run one live download end to end after the commands exist.

## Notes for the next session

- Stale `cargo`/`zoltan_lib` processes from killed test runs can lock
  `target/debug/deps/zoltan_lib-*.exe` and cause LNK1104. Stop them before a test run.
- Background shells with `&` hang the command tool. Use `process {action:"start"}` and poll logs.
- Tests take 1-2 minutes (linking is slow). Build after UI asset changes takes about 1-2 minutes.
- `Read.txt` stays modified and uncommitted on purpose.
