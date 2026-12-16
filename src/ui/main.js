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

let posts = [];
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
  card.appendChild(thumb);

  const body = document.createElement("div");
  body.className = "card-body";
  const title = document.createElement("div");
  title.className = "card-title";
  title.textContent = post.title || "(no title)";
  body.appendChild(title);
  card.appendChild(body);

  if (post.asset_id != null && post.poster_url && post.state !== "rejected") {
    loadPoster(post.asset_id, thumb, ph);
  } else if (post.state === "rejected") {
    ph.textContent = post.reason || "rejected";
  }
  return card;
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

// ---- wiring ----
grid.addEventListener("scroll", () => render(), { passive: true });
window.addEventListener("resize", () => layout());
crawlBtn.addEventListener("click", () => loadPostsOnly(true));
siteSelect.addEventListener("change", () => {});

async function loadPostsOnly() {
  await refreshPosts();
}

window.addEventListener("DOMContentLoaded", async () => {
  await loadSites();
  await refreshPosts();
});
