// ZOLTAN capture script, injected into the webview for IPS and Cloudflare
// sites (Phase 6). It never reads the src property of an img element: images
// come from data-src, data-orig-file and href only.
//
// Rust calls these functions through eval_with_callback and reads the JSON.
(() => {
  "use strict";

  const IMG_EXT = /\.(jpe?g|png|webp|gif|bmp|avif)(\?|#|$)/i;

  function textOf(el) {
    return el ? (el.textContent || "").trim() : "";
  }

  function attr(el, name) {
    return el ? (el.getAttribute(name) || "").trim() : "";
  }

  function abs(u) {
    try {
      return new URL(u, location.href).href;
    } catch (e) {
      return "";
    }
  }

  const Z = {};

  // Cloudflare interstitial markers.
  Z.isCloudflare = () => {
    const title = (document.title || "").toLowerCase();
    if (
      title.includes("just a moment") ||
      title.includes("attention required") ||
      title.includes("checking your browser")
    ) {
      return true;
    }
    if (
      document.querySelector(
        "#challenge-form, #cf-challenge-running, #cf-please-wait, .cf-browser-verification"
      )
    ) {
      return true;
    }
    if (document.querySelector('iframe[src*="challenges.cloudflare.com"]')) {
      return true;
    }
    return false;
  };

  Z.pageState = () => ({
    ready: document.readyState,
    cf: Z.isCloudflare(),
    url: location.href,
  });

  // Spoilers (step 6.5): scroll each toggle into view and click it in one
  // batch. Runs after scrollIntoView so lazy content opens.
  Z.openSpoilers = () => {
    const els = Array.from(
      document.querySelectorAll('[data-role="spoilerToggle"], .ipsSpoiler')
    );
    let clicked = 0;
    for (const el of els) {
      try {
        el.scrollIntoView({ block: "center" });
        el.click();
        clicked++;
      } catch (e) {
        // A broken toggle does not stop the batch.
      }
    }
    return clicked;
  };

  Z.capture = () => {
    const embeds = [];
    const pushEmbed = (u) => {
      const full = abs(u);
      if (!full || /^javascript:|^about:|^data:/i.test(full)) return;
      if (!embeds.includes(full)) embeds.push(full);
    };
    for (const sel of [
      ".ipsEmbed iframe",
      "iframe[src]",
      "video[src]",
      "video source[src]",
    ]) {
      document.querySelectorAll(sel).forEach((el) => pushEmbed(attr(el, "src")));
    }

    // Inline images and attachments: data-src, data-orig-file, href only.
    const images = [];
    const seen = new Set();
    const addImg = (u, lightbox) => {
      const full = abs(u);
      if (!full || seen.has(full)) return;
      seen.add(full);
      const lb = lightbox ? abs(lightbox) : "";
      images.push({ url: full, lightbox: lb && lb !== full ? lb : null });
    };

    document
      .querySelectorAll("img[data-src], img[data-orig-file]")
      .forEach((img) => {
        const a = img.closest("a[href]");
        const href = a ? attr(a, "href") : "";
        const useHref =
          href && !/^#|^javascript:/i.test(href) && href.toLowerCase() !== "#" ? href : null;
        const ds = attr(img, "data-orig-file") || attr(img, "data-src");
        if (ds) addImg(ds, useHref);
      });

    document.querySelectorAll("a[href]").forEach((a) => {
      const href = attr(a, "href");
      if (!href) return;
      if (IMG_EXT.test(href)) addImg(href, null);
    });

    // Attribution (step 6.7). Missing attribution is not fatal.
    const authorEl = document.querySelector('a[href*="/profile/"]');
    const timeEl = document.querySelector("time[datetime]");
    const ogTitle = document.querySelector('meta[property="og:title"]');
    const h1 = document.querySelector("h1");
    const title = (ogTitle && attr(ogTitle, "content")) || textOf(h1) || document.title || "";

    return {
      url: location.href,
      title,
      author: textOf(authorEl) || null,
      posted_at: timeEl ? attr(timeEl, "datetime") || null : null,
      embeds,
      images,
      cf: Z.isCloudflare(),
    };
  };

  window.__zoltanCapture = Z;
})();
