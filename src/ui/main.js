// ZOLTAN UI: Browse grid, Post pane with player, Downloads queue.
const { invoke } = window.__TAURI__.core;

const CARD_W = 220;
const GAP = 12;
const ROW_H = 196;
const OVERSCAN = 2;

const grid = document.querySelector("#grid");
const siteSelect = document.querySelector("#site-select");
const crawlBtn = document.querySelector("#crawl-btn");
const statusEl = document.querySelector("#status");
const pageInfoEl = document.querySelector("#page-info");
const resumeInfoEl = document.querySelector("#resume-info");
const elapsedEl = document.querySelector("#elapsed");
const postEl = document.querySelector("#post");
const dlListEl = document.querySelector("#dl-list");
const dlCountEl = document.querySelector("#dl-count");
const cleanupBtn = document.querySelector("#cleanup-btn");
const captureUrlEl = document.querySelector("#capture-url");
const capturePageEl = document.querySelector("#capture-page");
const openCaptureBtn = document.querySelector("#open-capture");
const captureBtn = document.querySelector("#capture-btn");
const galleryBtn = document.querySelector("#gallery-btn");
const captureNoteEl = document.querySelector("#capture-note");
const captureResultEl = document.querySelector("#capture-result");
const driftWarningEl = document.querySelector("#drift-warning");
const registrySummaryEl = document.querySelector("#registry-summary");
const registryPathEl = document.querySelector("#registry-path");
const registryTextEl = document.querySelector("#registry-text");
const registrySaveBtn = document.querySelector("#registry-save");
const registryReloadBtn = document.querySelector("#registry-reload");
const registryStatusEl = document.querySelector("#registry-status");
const lockScreenEl = document.querySelector("#lock-screen");
const lockPasswordEl = document.querySelector("#lock-password");
const lockUnlockBtn = document.querySelector("#lock-unlock");
const lockErrorEl = document.querySelector("#lock-error");
const securitySummaryEl = document.querySelector("#security-summary");
const securityPathEl = document.querySelector("#security-path");
const securityCurrentEl = document.querySelector("#security-current");
const securityNewEl = document.querySelector("#security-new");
const securitySaveBtn = document.querySelector("#security-save");
const securityClearBtn = document.querySelector("#security-clear");
const securityStatusEl = document.querySelector("#security-status");
const secureDeleteBtn = document.querySelector("#secure-delete-btn");
const clearHistoryBtn = document.querySelector("#clear-history-btn");
const confirmModalEl = document.querySelector("#confirm-modal");
const confirmTextEl = document.querySelector("#confirm-text");
const confirmOkBtn = document.querySelector("#confirm-ok");
const confirmCancelBtn = document.querySelector("#confirm-cancel");
let selectedAssets = new Set();
let currentHls = null;
let appBooted = false;
let pendingConfirm = null;
let registryDirty = false;
let captureOpen = false;
let capturing = false;

let posts = [];
let crawling = false;
let crawlStartedAt = 0;
let elapsedTimer = null;
let cols = 1;
let rangeStart = -1;
let rangeEnd = -1;
let inner = null;
const posterUrls = new Map(); // asset_id -> blob object URL
const posterPending = new Set();

const tabs = [...document.querySelectorAll(".tab")];
let activePane = "browse";
let sidecars = {
  ready: false,
  missing: ["yt-dlp", "ffmpeg"],
  yt_dlp: null,
  ffmpeg: null,
  yt_latest: null,
  yt_outdated: false,
  yt_checked: false,
  yt_check_error: null,
};
let currentPost = null;
let currentDetail = null;
let selectedFormat = 0;
let downloads = [];
const dlProgress = new Map(); // id -> { percent, speed, bytes_total }

function setStatus(text) {
  statusEl.textContent = text || "";
}

function escapeHtml(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  })[c]);
}

// Step 9.2/9.4: one hint per failure name from PROJECT.md §15.
function failureHint(reason) {
  const r = String(reason || "").toLowerCase();
  if (r.includes("cloudflare")) {
    return "Cloudflare blocked the request. Open the capture webview, pass the check, then retry.";
  }
  if (r.includes("extractor outdated")) {
    return "yt-dlp needs an update. Use Update yt-dlp.";
  }
  if (r.includes("unsupported host")) {
    return "This host is not supported by the app.";
  }
  if (r.includes("expired") || r.includes("403")) {
    return "Signed URL expired. Re-resolve the post, then retry.";
  }
  if (r.includes("insufficient space")) {
    return "Disk is low. The download pauses and resumes automatically when space returns.";
  }
  if (r.includes("selector drift")) {
    return "The site layout changed. Edit the registry selectors.";
  }
  if (r.includes("truncated")) {
    return "Download was incomplete. Retry from the .part.";
  }
  if (r.includes("cancelled")) {
    return "Cancelled. No part file was kept.";
  }
  return "";
}

function reasonHintHtml(reason) {
  const hint = failureHint(reason);
  return hint ? `<div class="mini-note">${escapeHtml(hint)}</div>` : "";
}

// ---------- panes ----------
function showPane(name) {
  activePane = name;
  for (const t of tabs) t.classList.toggle("active", t.dataset.pane === name);
  for (const p of document.querySelectorAll(".pane")) {
    p.classList.toggle("active", p.id === `${name}-pane`);
  }
  if (name === "browse") layout();
  if (name === "downloads") refreshDownloads();
}

for (const t of tabs) {
  t.addEventListener("click", () => showPane(t.dataset.pane));
}

// ---------- sites + posts ----------
function fillSites(names) {
  const current = siteSelect.value;
  siteSelect.innerHTML = "";
  for (const name of names) {
    const opt = document.createElement("option");
    opt.value = name;
    opt.textContent = name;
    siteSelect.appendChild(opt);
  }
  if (names.includes(current)) siteSelect.value = current;
}

async function loadSites() {
  const names = await invoke("list_sites");
  fillSites(names);
}

async function refreshPosts() {
  posts = await invoke("list_posts");
  layout();
}

function computeCols() {
  const width = Math.max(1, grid.clientWidth - 20);
  return Math.max(1, Math.floor((width + GAP) / (CARD_W + GAP)));
}

function layout() {
  if (!grid.clientWidth) return;
  cols = computeCols();
  if (!inner) {
    inner = document.createElement("div");
    inner.className = "grid-inner";
    grid.appendChild(inner);
  }
  if (posts.length === 0) {
    inner.innerHTML = '<div class="empty">No posts yet. Use Crawl listings.</div>';
    inner.style.height = "100px";
    rangeStart = rangeEnd = -1;
    return;
  }
  const rows = Math.ceil(posts.length / cols);
  inner.style.height = `${rows * ROW_H}px`;
  rangeStart = rangeEnd = -1;
  render();
}

function render() {
  if (!inner || posts.length === 0) return;
  const rows = Math.ceil(posts.length / cols);
  const scrollTop = grid.scrollTop;
  const viewH = grid.clientHeight;
  const start = Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN);
  const end = Math.min(rows, Math.ceil((scrollTop + viewH) / ROW_H) + OVERSCAN);
  if (start === rangeStart && end === rangeEnd) return;
  rangeStart = start;
  rangeEnd = end;

  const frag = document.createDocumentFragment();
  for (let r = start; r < end; r++) {
    const rowEl = document.createElement("div");
    rowEl.className = "row";
    rowEl.style.top = `${r * ROW_H}px`;
    rowEl.style.height = `${ROW_H - 8}px`;
    for (let c = 0; c < cols; c++) {
      const idx = r * cols + c;
      if (idx >= posts.length) break;
      rowEl.appendChild(buildCard(posts[idx]));
    }
    frag.appendChild(rowEl);
  }
  inner.innerHTML = "";
  inner.appendChild(frag);
}

function buildCard(post) {
  const card = document.createElement("article");
  card.className = "card" + (post.state === "rejected" ? " rejected" : "");
  card.tabIndex = 0;
  card.title = "Open post";
  const thumb = document.createElement("div");
  thumb.className = "thumb";
  const ph = document.createElement("div");
  ph.className = "placeholder";
  ph.textContent = "…";
  thumb.appendChild(ph);

  const badge = document.createElement("div");
  badge.className = "reject-badge";
  badge.hidden = true;
  thumb.appendChild(badge);

  if (post.duration != null) {
    const dur = document.createElement("span");
    dur.className = "duration-badge";
    dur.textContent = formatDuration(post.duration);
    thumb.appendChild(dur);
  }
  card.appendChild(thumb);

  const body = document.createElement("div");
  body.className = "card-body";
  const title = document.createElement("div");
  title.className = "card-title";
  title.textContent = post.title || "(no title)";
  body.appendChild(title);

  const meta = document.createElement("div");
  meta.className = "meta";
  const views = document.createElement("span");
  views.className = "views";
  views.textContent = post.views != null ? `${formatCount(post.views)} views` : "";
  meta.appendChild(views);
  body.appendChild(meta);
  card.appendChild(body);

  applyBadge(badge, post);
  if (post.asset_id != null && post.poster_url && post.state !== "rejected") {
    loadPoster(post.asset_id, thumb, ph);
  } else if (post.state === "rejected") {
    ph.textContent = "";
  }
  const open = () => openPost(post);
  card.addEventListener("click", open);
  card.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      open();
    }
  });
  return card;
}

function formatDuration(sec) {
  const s = Math.max(0, Number(sec) || 0);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
}

function formatCount(n) {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}K`;
  return String(n);
}

function formatBytes(n) {
  if (n == null) return "?";
  if (n >= 1024 ** 3) return `${(n / 1024 ** 3).toFixed(2)} GiB`;
  if (n >= 1024 ** 2) return `${(n / 1024 ** 2).toFixed(1)} MiB`;
  if (n >= 1024) return `${(n / 1024).toFixed(0)} KiB`;
  return `${n} B`;
}

function applyBadge(badge, post) {
  if (post.state === "rejected") {
    badge.hidden = false;
    badge.textContent = `REJECTED: ${post.reason || "filtered"}`;
  } else {
    badge.hidden = true;
    badge.textContent = "";
  }
}

async function loadPoster(assetId, thumb, placeholder) {
  if (posterUrls.has(assetId)) {
    applyPoster(thumb, placeholder, posterUrls.get(assetId));
    return;
  }
  if (posterPending.has(assetId)) return;
  posterPending.add(assetId);
  try {
    const data = await invoke("get_poster", { assetId });
    const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    const url = URL.createObjectURL(new Blob([bytes], { type: sniffType(bytes) }));
    posterUrls.set(assetId, url);
    if (thumb.isConnected) applyPoster(thumb, placeholder, url);
  } catch (e) {
    if (placeholder.isConnected) placeholder.textContent = "no poster";
  } finally {
    posterPending.delete(assetId);
  }
}

function sniffType(bytes) {
  if (bytes[0] === 0xff && bytes[1] === 0xd8) return "image/jpeg";
  if (bytes[0] === 0x89 && bytes[1] === 0x50) return "image/png";
  if (bytes[0] === 0x47 && bytes[1] === 0x49) return "image/gif";
  return "image/webp";
}

function applyPoster(thumb, placeholder, url) {
  const img = new Image();
  img.onload = () => {
    placeholder.remove();
    thumb.prepend(img);
  };
  img.src = url;
}

async function onPosterUpdated() {
  const { listen } = window.__TAURI__.event;
  await listen("poster-updated", (event) => {
    const { asset_id, state, reason } = event.payload || {};
    for (const post of posts) {
      if (post.asset_id === asset_id) {
        post.state = state;
        post.reason = reason;
      }
    }
    rangeStart = rangeEnd = -1;
    render();
  });
}

// ---------- crawl progress, elapsed timer, Esc ----------
function setPageInfo(page, items) {
  pageInfoEl.textContent = `Page ${page} · ${items} items`;
}

function formatElapsed(ms) {
  const total = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(total / 60);
  const s = String(total % 60).padStart(2, "0");
  return `${m}:${s}`;
}

function startTimer() {
  stopTimer();
  crawlStartedAt = Date.now();
  elapsedEl.textContent = "0:00";
  elapsedTimer = setInterval(() => {
    elapsedEl.textContent = formatElapsed(Date.now() - crawlStartedAt);
  }, 250);
}

function stopTimer() {
  if (elapsedTimer) {
    clearInterval(elapsedTimer);
    elapsedTimer = null;
  }
  elapsedEl.textContent = formatElapsed(Date.now() - crawlStartedAt);
}

function showDrift(text) {
  driftWarningEl.hidden = false;
  driftWarningEl.textContent = text;
}

function clearDrift() {
  driftWarningEl.hidden = true;
  driftWarningEl.textContent = "";
}

async function onCrawlProgress() {
  const { listen } = window.__TAURI__.event;
  await listen("crawl-progress", async (event) => {
    const p = event.payload || {};
    setPageInfo(p.page || 0, p.fresh || 0);
    if (p.drift) showDrift(p.drift);
    await refreshPosts();
  });
}

async function startCrawl() {
  if (crawling) return;
  const name = siteSelect.value;
  if (!name) return;
  crawling = true;
  crawlBtn.disabled = true;
  clearDrift();
  setStatus(`crawling ${name}…`);
  setPageInfo(0, 0);
  startTimer();
  try {
    const report = await invoke("crawl_site", { name, maxPages: 10 });
    const warnings = report.warnings || [];
    if (warnings.length) {
      const w = warnings[0];
      showDrift(`${w.reason}: ${w.detail} (${w.site} page ${w.page})`);
    }
    setStatus(
      `done · ${report.pages} pages · ${report.new_posts} new · ${report.stop}${
        warnings.length ? " · selector drift" : ""
      }`
    );
  } catch (e) {
    setStatus(`crawl failed: ${e}`);
  } finally {
    stopTimer();
    crawling = false;
    crawlBtn.disabled = false;
    await refreshPosts();
    await refreshResumeInfo();
  }
}

async function refreshResumeInfo() {
  try {
    const list = await invoke("crawl_resume_info");
    resumeInfoEl.textContent = list.length
      ? `Resume: ${list.map((r) => `${r.site} page ${r.page}`).join(", ")}`
      : "";
  } catch (e) {
    resumeInfoEl.textContent = "";
  }
}

async function cancelCrawl() {
  if (!crawling) return;
  setStatus("cancelling…");
  try {
    await invoke("cancel_crawl");
  } catch (e) {
    setStatus(`cancel failed: ${e}`);
  }
}

// ---------- IPS capture (Phase 6) ----------
async function openCaptureWindow() {
  const url = captureUrlEl.value.trim();
  if (!url) {
    setStatus("paste a forum topic URL first");
    return;
  }
  const page = Math.max(1, parseInt(capturePageEl.value, 10) || 1);
  try {
    await invoke("open_capture_window", {
      url,
      site: siteSelect.value || null,
      page,
    });
    captureOpen = true;
    captureBtn.disabled = false;
    captureNoteEl.textContent =
      "Webview opened with a saved profile. Pass Cloudflare or log in there, then press Capture page.";
    setStatus("capture webview opened");
  } catch (e) {
    setStatus(`capture window failed: ${e}`);
  }
}

async function runCapture() {
  if (capturing) return;
  if (!captureOpen) {
    setStatus("open the forum page in the webview first");
    return;
  }
  capturing = true;
  captureBtn.disabled = true;
  captureNoteEl.textContent = "Waiting for the page (Esc cancels)…";
  setStatus("capturing page…");
  try {
    const out = await invoke("capture_page", { site: siteSelect.value || null });
    renderCaptureResult(out);
    setStatus(
      `captured · ${out.images.length} image(s) · ${out.spoilers_clicked} spoiler(s) opened · ${out.cookies_exported} cookie(s)`
    );
    if (out.stored) await refreshPosts();
  } catch (e) {
    captureNoteEl.textContent = `capture failed: ${e}`;
    setStatus(`capture failed: ${e}`);
  } finally {
    capturing = false;
    captureBtn.disabled = false;
  }
}

function renderCaptureResult(out) {
  captureResultEl.hidden = false;
  const images = (out.images || [])
    .map((img) => {
      const name = String(img.url).split("/").pop() || img.url;
      return `<span class="chip ${escapeHtml(img.state)}" title="${escapeHtml(img.url)}${
        img.reason ? " — " + escapeHtml(img.reason) : ""
      }">${escapeHtml(name)}${
        img.reason ? " · " + escapeHtml(img.reason) : " · " + escapeHtml(img.source)
      }</span>`;
    })
    .join("");
  const embeds = (out.embeds || [])
    .map((e) => `<span class="chip" title="${escapeHtml(e)}">${escapeHtml(e)}</span>`)
    .join("");
  captureResultEl.innerHTML = `
    <div class="cap-title">${escapeHtml(out.title || "(no title)")}${
      out.stored ? ` · saved as post #${out.post_id}` : " · not saved (site not in registry)"
    }${out.cf_retried ? " · Cloudflare retry used" : ""}</div>
    <div class="cap-meta">
      <span>${escapeHtml(out.url)}</span>
      <span>author: ${escapeHtml(out.author || "—")}</span>
      <span>posted: ${escapeHtml(out.posted_at || "—")}</span>
      <span>spoilers: ${out.spoilers_clicked}</span>
      <span>cookies: ${out.cookies_exported}</span>
    </div>
    <div class="cap-imgs">${images || '<span class="chip">no images captured</span>'}${
      embeds ? " " + embeds : ""
    }</div>`;
}

// ---------- Gallery capture (Phase 7) ----------
async function runGalleryCapture() {
  const url = captureUrlEl.value.trim();
  if (!url) {
    setStatus("paste a gallery URL first");
    return;
  }
  galleryBtn.disabled = true;
  captureNoteEl.textContent = "Fetching gallery page over plain HTTP…";
  setStatus("capturing gallery set…");
  try {
    const out = await invoke("capture_gallery", {
      url,
      site: siteSelect.value || null,
    });
    renderGalleryResult(out);
    const eligible = out.images.filter((i) => i.state === "eligible").length;
    setStatus(`gallery · ${out.images.length} image(s) · ${eligible} eligible`);
    captureNoteEl.textContent = out.stored
      ? `Gallery set saved as post #${out.post_id}. Open it in Browse to download the set.`
      : "Gallery parsed but not saved: the selected site is not a gallery in the registry.";
    if (out.stored) await refreshPosts();
  } catch (e) {
    captureNoteEl.textContent = `gallery capture failed: ${e}`;
    setStatus(`gallery capture failed: ${e}`);
  } finally {
    galleryBtn.disabled = false;
  }
}

function renderGalleryResult(out) {
  captureResultEl.hidden = false;
  const images = (out.images || [])
    .map((img) => {
      const name = String(img.url).split("/").pop() || img.url;
      return `<span class="chip ${escapeHtml(img.state)}" title="${escapeHtml(img.url)}${
        img.reason ? " — " + escapeHtml(img.reason) : ""
      }">${escapeHtml(name)}${img.reason ? " · " + escapeHtml(img.reason) : ""}</span>`;
    })
    .join("");
  captureResultEl.innerHTML = `
    <div class="cap-title">${escapeHtml(out.title || "(no title)")}${
      out.stored ? ` · saved as post #${out.post_id}` : " · not saved (site is not a gallery in the registry)"
    }</div>
    <div class="cap-meta">
      <span>${escapeHtml(out.url)}</span>
      <span>author: ${escapeHtml(out.author || "—")}</span>
      <span>posted: ${escapeHtml(out.posted_at || "—")}</span>
    </div>
    <div class="cap-imgs">${images || '<span class="chip">no images captured</span>'}</div>`;
}

// ---------- Post pane (Phase 3 + Phase 5) ----------
async function openPost(post) {
  currentPost = post;
  currentDetail = null;
  selectedFormat = 0;
  showPane("post");
  postEl.innerHTML = '<div class="empty">Resolving post…</div>';
  setStatus(`resolving ${post.title || post.url}…`);
  try {
    const detail = await invoke("resolve_post", { postId: post.id, force: false });
    if (currentPost !== post) return;
    currentDetail = detail;
    renderPost();
    setStatus(
      detail.cache_hit
        ? "resolved from cache"
        : detail.resolve_error
          ? `resolve: ${detail.resolve_error}`
          : "resolved"
    );
  } catch (e) {
    if (currentPost !== post) return;
    postEl.innerHTML = `<div class="empty"><div class="error-box">${escapeHtml(e)}</div>
      <button id="retry-resolve" type="button">Retry</button></div>`;
    postEl.querySelector("#retry-resolve")?.addEventListener("click", () => forceResolve());
    setStatus(`resolve failed: ${e}`);
  }
}

async function forceResolve() {
  if (!currentPost) return;
  const post = currentPost;
  postEl.innerHTML = '<div class="empty">Re-resolving post…</div>';
  setStatus("cache dropped, resolving again…");
  try {
    const detail = await invoke("resolve_post", { postId: post.id, force: true });
    if (currentPost !== post) return;
    currentDetail = detail;
    selectedFormat = 0;
    renderPost();
    setStatus(detail.resolve_error ? `resolve: ${detail.resolve_error}` : "re-resolved");
  } catch (e) {
    setStatus(`resolve failed: ${e}`);
    postEl.innerHTML = `<div class="empty"><div class="error-box">${escapeHtml(e)}</div></div>`;
  }
}

function destroyHls() {
  if (currentHls) {
    try {
      currentHls.destroy();
    } catch (e) {
      void e;
    }
    currentHls = null;
  }
}

function renderPost() {
  destroyHls();
  const d = currentDetail;
  if (!d) return;
  const fmt = d.formats[selectedFormat] || null;
  const canDownload = sidecars.ready && !!fmt;
  const isGallery = d.host_kind === "gallery";
  const canDownloadSet = isGallery && d.inline_images.some((i) => i.state === "eligible");

  const formatsHtml = d.formats.length
    ? d.formats
        .map((f, i) => {
          const label = [f.format_id || "direct", f.ext].filter(Boolean).join(" · ");
          return `<div class="format ${i === selectedFormat ? "selected" : ""}" data-format="${i}" role="radio" aria-checked="${i === selectedFormat}" tabindex="0">
            <span class="name">${escapeHtml(label)}</span>
            <span class="size">${f.filesize != null ? formatBytes(f.filesize) : "size ?"}</span>
          </div>`;
        })
        .join("")
    : '<div class="mini-note">No formats yet.</div>';

  const isHls = !!d.direct_url && d.direct_url.toLowerCase().includes(".m3u8");
  const playerHtml = d.direct_url
    ? `<div class="player">
         <video id="player" controls preload="metadata"${isHls ? "" : ` src="${escapeHtml(d.direct_url)}"`}></video>
       </div>
       <div class="mini-note">Player streams the direct URL from the resolver cache. Playback never writes to the download folder.${
         isHls ? " HLS (.m3u8) plays through the bundled hls.js player." : ""
       }</div>`
    : `<div class="player"><div class="no-video">No direct URL yet.${
        d.resolve_error ? ` ${escapeHtml(d.resolve_error)}` : ""
      }</div></div>`;

  const inlineHtml = d.inline_images
    .map((img, i) => {
      const cls = img.state === "rejected" ? "img rejected" : "img";
      return `<div class="${cls}" data-inline="${i}">
        <span class="ph">${img.state === "rejected" ? "" : "…"}</span>
        ${
          img.state === "rejected"
            ? `<div class="reject-badge">REJECTED: ${escapeHtml(img.reason || "filtered")}</div>`
            : ""
        }
      </div>`;
    })
    .join("");

  const gateNote = sidecars.ready
    ? ""
    : `<div class="error-box">Downloads are blocked. Missing sidecar: ${escapeHtml(
        sidecars.missing.join(", ")
      )}</div>`;

  const updateNote = sidecars.yt_outdated
    ? `<div class="error-box">yt-dlp update available: ${escapeHtml(sidecars.yt_latest)} (have ${escapeHtml(
        sidecars.yt_dlp || "missing"
      )})</div>`
    : sidecars.yt_check_error
      ? `<div class="mini-note">update check failed: ${escapeHtml(sidecars.yt_check_error)}</div>`
      : sidecars.yt_checked && sidecars.yt_dlp
        ? `<div class="mini-note">yt-dlp is current (${escapeHtml(sidecars.yt_dlp)}).</div>`
        : '<div class="mini-note">Latest version not checked yet.</div>';

  postEl.innerHTML = `
    <div class="post-grid">
      <div>
        <h1 class="post-title">${escapeHtml(d.title || currentPost?.title || "(no title)")}</h1>
        <div class="post-meta">
          <span>${escapeHtml(d.url)}</span>
          ${d.duration != null ? `<span>${formatDuration(d.duration)}</span>` : ""}
          ${d.views != null ? `<span>${formatCount(d.views)} views</span>` : ""}
          <span>embed: ${escapeHtml(d.host_kind)}${d.direct_mp4 ? " (direct mp4)" : ""}</span>
        </div>
        ${d.resolve_error ? `<div class="error-box">resolve failed: ${escapeHtml(d.resolve_error)}${reasonHintHtml(d.resolve_error)}</div>` : ""}
        ${
          d.resolve_error && d.resolve_error.startsWith("extractor outdated")
            ? `<div class="download-row"><button id="update-ytdlp-inline" type="button" class="small">Update yt-dlp</button></div>`
            : ""
        }
        ${playerHtml}
        <div class="panel" style="margin-top:12px">
          <h3>Inline images</h3>
          ${
            d.inline_images.length
              ? `<div class="inline">${inlineHtml}</div>`
              : '<div class="mini-note">No inline images on this page.</div>'
          }
          <div class="mini-note">Fetched through the app with the post as referer. Only data-src, data-orig-file and href are read. Rejected images keep their badge.</div>
        </div>
      </div>
      <div>
        <div class="panel">
          <h3>Formats</h3>
          <div class="formats" role="radiogroup">${formatsHtml}</div>
          ${gateNote}
          <div class="download-row">
            ${
              isGallery
                ? `<button class="primary" id="download-set-btn" type="button" ${
                    canDownloadSet ? "" : "disabled"
                  }>Download set</button>`
                : `<button class="primary" id="download-btn" type="button" ${
                    canDownload ? "" : "disabled"
                  }>Download</button>`
            }
            <button id="resolve-again" type="button" ${isGallery || sidecars.ready ? "" : "disabled"}>Re-resolve</button>
          </div>
          <div class="mini-note">${
            isGallery
              ? "Gallery set downloads use native fetch with the shared cookie jar and the post as referer, through .part files. Rejected images keep their badge."
              : "Resolve is cached in memory for 10 min. A CDN 403 drops the entry. Nothing is saved across restarts."
          }</div>
        </div>
        <div class="panel">
          <h3>Resolve info</h3>
          <div class="mini-note" style="word-break:break-all">${
            d.embed_url ? escapeHtml(d.embed_url) : "no embed"
          }</div>
          <div class="mini-note">Host kind: <b>${escapeHtml(d.host_kind)}</b> · ${
            d.cache_hit ? "cache hit" : "fresh resolve"
          }<br />Direct .mp4 skips yt-dlp.</div>
        </div>
        <div class="panel">
          <h3>Sidecars</h3>
          <div class="mini-note">yt-dlp: ${escapeHtml(sidecars.yt_dlp || "missing")}<br />ffmpeg: ${escapeHtml(
            sidecars.ffmpeg || "missing"
          )}</div>
          ${updateNote}
          <div class="download-row">
            <button id="update-ytdlp-btn" type="button" class="small" ${
              sidecars.yt_dlp ? "" : "disabled"
            }>Update yt-dlp</button>
            <button id="check-ytdlp-btn" type="button" class="small">Check update</button>
          </div>
          <div class="mini-note">One click runs yt-dlp -U. Launch checks the latest release version off the UI thread.</div>
        </div>
      </div>
    </div>`;

  const playerEl = postEl.querySelector("#player");
  if (isHls && playerEl && window.Hls) {
    if (Hls.isSupported()) {
      currentHls = new Hls();
      currentHls.loadSource(d.direct_url);
      currentHls.attachMedia(playerEl);
    } else if (playerEl.canPlayType("application/vnd.apple.mpegurl")) {
      playerEl.src = d.direct_url;
    }
  }

  postEl.querySelectorAll(".format").forEach((f) => {
    const pick = () => {
      selectedFormat = Number(f.dataset.format);
      renderPost();
    };
    f.addEventListener("click", pick);
    f.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        pick();
      }
    });
  });
  postEl.querySelector("#resolve-again")?.addEventListener("click", () => forceResolve());
  postEl.querySelector("#download-btn")?.addEventListener("click", () => startDownload());
  postEl.querySelector("#download-set-btn")?.addEventListener("click", () => startGalleryDownload());
  postEl.querySelector("#update-ytdlp-btn")?.addEventListener("click", () => updateYtDlp());
  postEl.querySelector("#check-ytdlp-btn")?.addEventListener("click", () => checkYtUpdate());
  postEl.querySelector("#update-ytdlp-inline")?.addEventListener("click", () => updateYtDlp());
  loadInlineImages(d);
}

async function loadInlineImages(detail) {
  const boxes = [...postEl.querySelectorAll(".inline .img")];
  for (const img of detail.inline_images) {
    if (img.state === "rejected") continue;
    const box = postEl.querySelector(`.inline .img[data-inline="${detail.inline_images.indexOf(img)}"]`);
    if (!box) continue;
    try {
      const data = await invoke("get_image", { url: img.url, postId: detail.post_id });
      const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : data;
      const url = URL.createObjectURL(new Blob([bytes], { type: sniffType(bytes) }));
      const el = new Image();
      el.onload = () => {
        box.querySelector(".ph")?.remove();
        box.prepend(el);
      };
      el.src = url;
    } catch (e) {
      if (!box.isConnected) continue;
      box.classList.add("rejected");
      box.querySelector(".ph")?.remove();
      const badge = document.createElement("div");
      badge.className = "reject-badge";
      badge.textContent = `REJECTED: ${e}`;
      box.appendChild(badge);
    }
  }
  void boxes;
}

async function startDownload() {
  const d = currentDetail;
  const fmt = d?.formats[selectedFormat];
  if (!d || !fmt) return;
  try {
    const row = await invoke("start_download", {
      postId: d.post_id,
      url: fmt.url,
      formatId: fmt.format_id,
      filesize: fmt.filesize,
      duration: d.duration,
      title: d.title,
    });
    setStatus(`queued download #${row.id}`);
    showPane("downloads");
  } catch (e) {
    setStatus(`download not started: ${e}`);
    const box = document.createElement("div");
    box.className = "error-box";
    box.style.marginTop = "10px";
    box.textContent = e;
    postEl.querySelector(".panel")?.appendChild(box);
  }
}

async function startGalleryDownload() {
  const d = currentDetail;
  if (!d) return;
  try {
    const rows = await invoke("start_gallery_download", { postId: d.post_id });
    const rejected = rows.filter((r) => r.state === "rejected").length;
    setStatus(
      `queued ${rows.length - rejected} image download(s)${
        rejected ? `, ${rejected} rejected by filter` : ""
      }`
    );
    showPane("downloads");
  } catch (e) {
    setStatus(`set download not started: ${e}`);
    const box = document.createElement("div");
    box.className = "error-box";
    box.style.marginTop = "10px";
    box.textContent = e;
    postEl.querySelector(".panel")?.appendChild(box);
  }
}

// ---------- sidecar update (Phase 8.3) ----------
async function refreshSidecars() {
  try {
    sidecars = await invoke("sidecar_status");
    if (!sidecars.ready) setStatus(`downloads blocked: missing ${sidecars.missing.join(", ")}`);
  } catch (e) {
    setStatus(`sidecar probe failed: ${e}`);
  }
}

async function checkYtUpdate() {
  setStatus("checking yt-dlp version…");
  try {
    sidecars = await invoke("check_yt_dlp_update");
    setStatus(
      sidecars.yt_outdated
        ? `yt-dlp update available: ${sidecars.yt_latest}`
        : sidecars.yt_check_error
          ? `yt-dlp check failed: ${sidecars.yt_check_error}`
          : "yt-dlp is current"
    );
  } catch (e) {
    setStatus(`yt-dlp check failed: ${e}`);
  }
  if (activePane === "post" && currentDetail) renderPost();
}

async function updateYtDlp() {
  setStatus("updating yt-dlp…");
  try {
    sidecars = await invoke("update_yt_dlp");
    setStatus(`yt-dlp updated: ${sidecars.yt_dlp || "ok"}`);
  } catch (e) {
    setStatus(`yt-dlp update failed: ${e}`);
    await refreshSidecars();
  }
  if (activePane === "post" && currentDetail) renderPost();
}

async function onYtCheck() {
  const { listen } = window.__TAURI__.event;
  await listen("yt-check-done", async () => {
    try {
      sidecars = await invoke("sidecar_status");
    } catch (e) {
      void e;
    }
    if (activePane === "post" && currentDetail) renderPost();
  });
}

// ---------- registry edit + hot reload (Phase 8.1) ----------
function renderRegistry(v) {
  registrySummaryEl.textContent = `${v.sites.length} site(s)${v.last_error ? " · edit error" : ""}`;
  registryPathEl.textContent = `${v.path} · reloads: ${v.reloads}`;
  registryStatusEl.textContent = v.last_error ? `edit error: ${v.last_error}` : "registry is valid";
  if (!registryDirty && registryTextEl.value !== v.text) registryTextEl.value = v.text;
}

async function loadRegistry() {
  try {
    const v = await invoke("get_registry");
    renderRegistry(v);
  } catch (e) {
    registryStatusEl.textContent = `registry failed: ${e}`;
  }
}

async function onRegistryFocus() {
  try {
    const v = await invoke("get_registry");
    renderRegistry(v);
    const names = await invoke("list_sites");
    fillSites(names);
  } catch (e) {
    void e;
  }
}

// ---------- Downloads pane ----------
async function refreshDownloads() {
  try {
    downloads = await invoke("list_downloads");
  } catch (e) {
    setStatus(`load downloads failed: ${e}`);
    return;
  }
  downloads.sort((a, b) => b.id - a.id);
  const ids = new Set(downloads.map((d) => d.asset_id));
  for (const id of [...selectedAssets]) {
    if (!ids.has(id)) selectedAssets.delete(id);
  }
  updateSecureDeleteButton();
  dlCountEl.textContent = String(downloads.filter((d) => !["done"].includes(d.state)).length);
  renderDownloads();
}

function updateSecureDeleteButton() {
  const n = selectedAssets.size;
  secureDeleteBtn.hidden = n === 0;
  secureDeleteBtn.textContent = n ? `SECURE DELETE (${n})` : "SECURE DELETE";
}

function renderDownloads() {
  if (downloads.length === 0) {
    dlListEl.innerHTML =
      '<div class="empty">Queue is empty. Open a post in Browse, pick a format and press Download.</div>';
    return;
  }
  dlListEl.innerHTML = "";
  for (const d of downloads) {
    const prog = dlProgress.get(d.id) || {};
    const total = d.bytes_total ?? prog.bytes_total ?? null;
    const done = prog.bytes_done ?? d.bytes_done ?? 0;
    const pct = total ? Math.min(100, Math.round((done / total) * 100)) : 0;
    const fileName = (d.path || "").split(/[\\/]/).pop() || d.path;

    const row = document.createElement("div");
    row.className = "dl";

    const main = document.createElement("div");
    const name = document.createElement("div");
    name.className = "name";
    name.textContent = fileName;
    main.appendChild(name);

    const sub = document.createElement("div");
    sub.className = "sub";
    sub.textContent = `#${d.id} · ${formatBytes(done)} / ${
      total != null ? formatBytes(total) : "?"
    }${prog.speed ? ` · ${prog.speed}` : ""} · ${d.path}`;
    main.appendChild(sub);

    const bar = document.createElement("div");
    bar.className =
      "bar" + (d.state === "done" ? " done" : d.state === "failed" || d.state === "rejected" ? " failed" : "");
    const fill = document.createElement("i");
    fill.style.width = (d.state === "done" ? 100 : pct) + "%";
    bar.appendChild(fill);
    main.appendChild(bar);

    if (d.reason) {
      const reason = document.createElement("div");
      reason.className =
        "reason" + (d.state === "failed" || d.state === "rejected" ? " bad" : "");
      reason.textContent = d.reason;
      main.appendChild(reason);
      const hint = failureHint(d.reason);
      if (hint) {
        const h = document.createElement("div");
        h.className = "mini-note";
        h.textContent = hint;
        main.appendChild(h);
      }
    }
    row.appendChild(main);

    const actions = document.createElement("div");
    actions.className = "actions";
    const sel = document.createElement("input");
    sel.type = "checkbox";
    sel.className = "dl-select";
    sel.title = "Select file for secure delete";
    sel.checked = selectedAssets.has(d.asset_id);
    sel.addEventListener("change", () => {
      if (sel.checked) selectedAssets.add(d.asset_id);
      else selectedAssets.delete(d.asset_id);
      updateSecureDeleteButton();
    });
    actions.appendChild(sel);
    const pill = document.createElement("span");
    pill.className = `pill ${d.state}`;
    pill.textContent = d.state;
    actions.appendChild(pill);

    const mk = (label, cls, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.className = cls;
      b.textContent = label;
      b.addEventListener("click", fn);
      return b;
    };
    if (d.state === "active") {
      actions.append(
        mk("Pause", "small", () => pauseDownload(d)),
        mk("Cancel", "small danger", () => cancelDownload(d))
      );
    } else if (d.state === "paused") {
      actions.append(
        mk("Resume", "small", () => resumeDownload(d)),
        mk("Cancel", "small danger", () => cancelDownload(d))
      );
    } else if (d.state === "queued") {
      actions.append(mk("Cancel", "small danger", () => cancelDownload(d)));
    } else if (d.state === "failed" || d.state === "rejected") {
      actions.append(
        mk("Retry", "small", () => resumeDownload(d)),
        mk("Remove", "small danger", () => removeDownload(d))
      );
    } else {
      actions.append(mk("Remove", "small", () => removeDownload(d)));
    }
    row.appendChild(actions);
    dlListEl.appendChild(row);
  }
}

async function pauseDownload(d) {
  const ok = await invoke("pause_download", { id: d.id });
  if (!ok) setStatus(`download #${d.id} is not running`);
  await refreshDownloads();
}

async function cancelDownload(d) {
  const ok = await invoke("cancel_download", { id: d.id });
  if (!ok) setStatus(`download #${d.id} is not running`);
  await refreshDownloads();
}

async function resumeDownload(d) {
  try {
    await invoke("resume_download", { id: d.id });
    setStatus(`resuming #${d.id}`);
  } catch (e) {
    setStatus(`resume failed: ${e}`);
  }
  await refreshDownloads();
}

async function removeDownload(d) {
  try {
    await invoke("delete_download", { id: d.id });
    dlProgress.delete(d.id);
  } catch (e) {
    setStatus(`remove failed: ${e}`);
  }
  await refreshDownloads();
}

async function onDownloadEvents() {
  const { listen } = window.__TAURI__.event;
  await listen("download-progress", (event) => {
    const p = event.payload || {};
    dlProgress.set(p.id, p);
    if (activePane === "downloads") renderDownloads();
  });
  await listen("downloads-changed", async () => {
    if (activePane === "downloads") await refreshDownloads();
    else {
      // Keep the badge count fresh without opening the pane.
      try {
        const list = await invoke("list_downloads");
        downloads = list.sort((a, b) => b.id - a.id);
        dlCountEl.textContent = String(downloads.filter((d) => d.state !== "done").length);
      } catch (e) {
        void e;
      }
    }
  });
}

// ---------- wiring ----------
grid.addEventListener("scroll", () => render(), { passive: true });
window.addEventListener("resize", () => {
  if (activePane === "browse") layout();
});
crawlBtn.addEventListener("click", () => startCrawl());
window.addEventListener("keydown", (e) => {
  if (document.body.classList.contains("locked")) return;
  if (e.key !== "Escape") return;
  if (capturing) {
    invoke("cancel_capture").catch(() => {});
    captureNoteEl.textContent = "cancelling capture…";
  } else {
    cancelCrawl();
  }
});
registryTextEl.addEventListener("input", () => {
  registryDirty = true;
});
registrySaveBtn.addEventListener("click", async () => {
  try {
    const v = await invoke("save_registry", { text: registryTextEl.value });
    registryDirty = false;
    renderRegistry(v);
    registryTextEl.value = v.text;
    await loadSites();
    setStatus(`registry saved · ${v.sites.length} site(s)`);
  } catch (e) {
    registryStatusEl.textContent = `save failed: ${e}`;
    setStatus(`registry save failed: ${e}`);
  }
});
registryReloadBtn.addEventListener("click", async () => {
  try {
    const v = await invoke("reload_registry");
    registryDirty = false;
    renderRegistry(v);
    registryTextEl.value = v.text;
    await loadSites();
    setStatus(
      v.last_error
        ? `registry reload failed: ${v.last_error}`
        : `registry reloaded · ${v.sites.length} site(s)`
    );
  } catch (e) {
    registryStatusEl.textContent = `reload failed: ${e}`;
    setStatus(`registry reload failed: ${e}`);
  }
});
window.addEventListener("focus", () => {
  onRegistryFocus();
});
openCaptureBtn.addEventListener("click", () => openCaptureWindow());
captureBtn.addEventListener("click", () => runCapture());
galleryBtn.addEventListener("click", () => runGalleryCapture());
captureUrlEl.addEventListener("keydown", (e) => {
  if (e.key === "Enter") openCaptureWindow();
});
// ---------- startup lock, security panel, secure delete (security UI) ----------
function showLockError(msg) {
  lockErrorEl.hidden = false;
  lockErrorEl.textContent = msg;
}

function showLock() {
  document.body.classList.add("locked");
  lockScreenEl.hidden = false;
  document.querySelector("#app").hidden = true;
}

function hideLock() {
  document.body.classList.remove("locked");
  lockScreenEl.hidden = true;
  document.querySelector("#app").hidden = false;
}

async function tryUnlock() {
  const password = lockPasswordEl.value;
  if (!password) {
    showLockError("Enter a password");
    return;
  }
  lockUnlockBtn.disabled = true;
  try {
    const ok = await invoke("unlock", { password });
    if (ok) {
      lockPasswordEl.value = "";
      lockErrorEl.hidden = true;
      hideLock();
      await bootApp();
    } else {
      showLockError("Wrong password");
      lockPasswordEl.select();
    }
  } catch (e) {
    showLockError(String(e));
  } finally {
    lockUnlockBtn.disabled = false;
  }
}

async function loadSecurity() {
  try {
    const st = await invoke("security_status");
    securitySummaryEl.textContent = st.locked ? "lock: on" : "lock: off";
    securityPathEl.textContent = st.path;
    securityStatusEl.textContent = st.error
      ? `error: ${st.error}`
      : st.locked
        ? "Password lock is on."
        : "No password set.";
  } catch (e) {
    securityStatusEl.textContent = `security status failed: ${e}`;
  }
}

function askConfirm(text, onOk) {
  confirmTextEl.textContent = text;
  pendingConfirm = onOk;
  confirmModalEl.hidden = false;
}

function closeConfirm() {
  confirmModalEl.hidden = true;
  pendingConfirm = null;
}

lockUnlockBtn.addEventListener("click", () => tryUnlock());
lockPasswordEl.addEventListener("keydown", (e) => {
  if (e.key === "Enter") tryUnlock();
});
confirmOkBtn.addEventListener("click", () => {
  const fn = pendingConfirm;
  closeConfirm();
  if (fn) fn();
});
confirmCancelBtn.addEventListener("click", closeConfirm);

securitySaveBtn.addEventListener("click", async () => {
  try {
    await invoke("set_password", {
      current: securityCurrentEl.value || null,
      newPassword: securityNewEl.value,
    });
    securityCurrentEl.value = "";
    securityNewEl.value = "";
    setStatus("password saved; lock is on for the next launch");
    await loadSecurity();
  } catch (e) {
    securityStatusEl.textContent = `set password failed: ${e}`;
    setStatus(`set password failed: ${e}`);
  }
});

securityClearBtn.addEventListener("click", async () => {
  try {
    await invoke("clear_password", { current: securityCurrentEl.value });
    securityCurrentEl.value = "";
    setStatus("password lock removed");
    await loadSecurity();
  } catch (e) {
    securityStatusEl.textContent = `remove lock failed: ${e}`;
    setStatus(`remove lock failed: ${e}`);
  }
});

secureDeleteBtn.addEventListener("click", () => {
  const ids = [...selectedAssets];
  if (ids.length === 0) return;
  askConfirm(
    "This will overwrite the files with random data and permanently delete them. This cannot be undone.",
    async () => {
      try {
        const n = await invoke("secure_delete_selected", { assetIds: ids.map(String) });
        selectedAssets = new Set();
        setStatus(`securely deleted ${n} file(s)`);
      } catch (e) {
        setStatus(`secure delete failed: ${e}`);
      }
      updateSecureDeleteButton();
      await refreshDownloads();
    }
  );
});

clearHistoryBtn.addEventListener("click", async () => {
  try {
    const n = await invoke("clear_activity_log");
    selectedAssets = new Set();
    setStatus(`cleared ${n} history row(s)`);
  } catch (e) {
    setStatus(`clear history failed: ${e}`);
  }
  updateSecureDeleteButton();
  await refreshDownloads();
});

cleanupBtn.addEventListener("click", async () => {
  try {
    const n = await invoke("cleanup_parts");
    setStatus(n ? `removed ${n} stale part file(s)` : "no stale part files");
  } catch (e) {
    setStatus(`cleanup failed: ${e}`);
  }
  await refreshDownloads();
});

async function bootApp() {
  if (appBooted) return;
  appBooted = true;
  await onPosterUpdated();
  await onCrawlProgress();
  await onDownloadEvents();
  await onYtCheck();
  await loadSites();
  await refreshPosts();
  await refreshSidecars();
  await refreshDownloads();
  await loadRegistry();
  await loadSecurity();
  await refreshResumeInfo();
}

// The lock overlay is in the HTML from the first paint. The app stays hidden
// until security_status says there is no password or unlock succeeds.
window.addEventListener("DOMContentLoaded", async () => {
  try {
    const st = await invoke("security_status");
    if (st.error) {
      showLock();
      showLockError(`security config error: ${st.error}`);
      return;
    }
    if (st.locked) {
      showLock();
      lockPasswordEl.focus();
      return;
    }
  } catch (e) {
    showLock();
    showLockError(`security check failed: ${e}`);
    return;
  }
  hideLock();
  await bootApp();
});
