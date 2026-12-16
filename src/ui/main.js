// ZOLTAN Browse pane: virtualized poster grid (Phase 2).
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
const elapsedEl = document.querySelector("#elapsed");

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

function setStatus(text) {
  statusEl.textContent = text || "";
}

async function loadSites() {
  const names = await invoke("list_sites");
  siteSelect.innerHTML = "";
  for (const name of names) {
    const opt = document.createElement("option");
    opt.value = name;
    opt.textContent = name;
    siteSelect.appendChild(opt);
  }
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
  // Force a re-render of the visible window.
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
  card.className = "card";
  const thumb = document.createElement("div");
  thumb.className = "thumb";
  const ph = document.createElement("div");
  ph.className = "placeholder";
  ph.textContent = "…";
  thumb.appendChild(ph);

  // Reject badge slot: filled only when the asset is rejected, never removed.
  const badge = document.createElement("div");
  badge.className = "reject-badge";
  badge.hidden = true;
  thumb.appendChild(badge);

  // Duration over the poster.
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
    const url = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
    posterUrls.set(assetId, url);
    if (thumb.isConnected) applyPoster(thumb, placeholder, url);
  } catch (e) {
    if (placeholder.isConnected) placeholder.textContent = "no poster";
  } finally {
    posterPending.delete(assetId);
  }
}

function applyPoster(thumb, placeholder, url) {
  const img = new Image();
  img.onload = () => {
    placeholder.remove();
    thumb.prepend(img);
  };
  img.src = url;
}

// A poster that turns out to be rejected (non-image bytes, bad size) is
// badged on the spot and stays in the grid.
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
    // Rebuild the visible window so the badge shows.
    rangeStart = rangeEnd = -1;
    render();
  });
}

// ---- crawl progress, elapsed timer, Esc (step 2.4) ----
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

async function onCrawlProgress() {
  const { listen } = window.__TAURI__.event;
  await listen("crawl-progress", async (event) => {
    const p = event.payload || {};
    setPageInfo(p.page || 0, p.fresh || 0);
    await refreshPosts();
  });
}

async function startCrawl() {
  if (crawling) return;
  const name = siteSelect.value;
  if (!name) return;
  crawling = true;
  crawlBtn.disabled = true;
  setStatus(`crawling ${name}…`);
  setPageInfo(0, 0);
  startTimer();
  try {
    const report = await invoke("crawl_site", { name, maxPages: 10 });
    setStatus(
      `done · ${report.pages} pages · ${report.new_posts} new · ${report.stop}`
    );
  } catch (e) {
    setStatus(`crawl failed: ${e}`);
  } finally {
    stopTimer();
    crawling = false;
    crawlBtn.disabled = false;
    await refreshPosts();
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

// ---- wiring ----
grid.addEventListener("scroll", () => render(), { passive: true });
window.addEventListener("resize", () => layout());
crawlBtn.addEventListener("click", () => startCrawl());
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") cancelCrawl();
});

window.addEventListener("DOMContentLoaded", async () => {
  await onPosterUpdated();
  await onCrawlProgress();
  await loadSites();
  await refreshPosts();
});
