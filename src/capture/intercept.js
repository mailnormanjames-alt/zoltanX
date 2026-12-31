// ZOLTAN intercept script: collects direct video URLs from an embed page
// when yt-dlp cannot handle the host. Hooks fetch/XHR and media elements.
(() => {
  "use strict";
  if (window.__zoltanIntercept) return;
  window.__zoltanVideoUrls = [];
  const push = (u) => {
    if (!u || typeof u !== "string") return;
    if (!/\.m3u8|\.mp4|\.webm/i.test(u)) return;
    try { u = new URL(u, location.href).href; } catch (e) { return; }
    if (!window.__zoltanVideoUrls.includes(u)) window.__zoltanVideoUrls.push(u);
  };

  // Hook fetch
  const origFetch = window.fetch;
  window.fetch = function (input, init) {
    try {
      const u = typeof input === "string" ? input : (input && input.url);
      push(u);
    } catch (e) {}
    return origFetch.apply(this, arguments);
  };

  // Hook XHR
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    try { push(url); } catch (e) {}
    return origOpen.apply(this, arguments);
  };

  // Hook media src property
  try {
    const proto = HTMLMediaElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, "src");
    if (desc && desc.set) {
      Object.defineProperty(proto, "src", {
        set(v) { push(v); desc.set.call(this, v); },
        get() { return desc.get.call(this); },
        configurable: true,
      });
    }
  } catch (e) {}

  // Observe DOM for video/source elements
  const scan = () => {
    document.querySelectorAll("video, source").forEach((el) => {
      push(el.getAttribute("src"));
    });
    // Also scan inline scripts for m3u8/mp4 URLs
    document.querySelectorAll("script").forEach((s) => {
      const t = s.textContent || "";
      const re = /https?:\/\/[^"'`\s<>]+?\.(?:m3u8|mp4)(?:[^"'`\s<>]*)/gi;
      let m;
      while ((m = re.exec(t)) !== null) push(m[0]);
    });
  };
  scan();
  const obs = new MutationObserver(scan);
  obs.observe(document.documentElement || document.body, { childList: true, subtree: true });

  // Periodic scan
  setInterval(scan, 1000);

  setTimeout(() => {
    const playBtn = document.querySelector('.play-btn, .vjs-play-control, button[aria-label="Play"], .jw-icon-playback, video');
    if (playBtn) {
      console.log('[ZOLTAN INTERCEPT] Clicking play button...');
      playBtn.click();
      if (typeof playBtn.play === 'function') {
        playBtn.play().catch(() => {});
      }
    }
  }, 2000);

  window.__zoltanIntercept = { urls: () => window.__zoltanVideoUrls };
})();