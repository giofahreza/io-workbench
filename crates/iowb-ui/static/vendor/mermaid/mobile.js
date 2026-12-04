(() => {
  const assetBase = new URL(".", document.currentScript.src);
  let previewDocument = null;

  function loadPreviewDocument() {
    if (previewDocument) return previewDocument;
    previewDocument = Promise.all(["diagram.html", "mermaid.min.js", "diagram.js"].map(async (name) => {
      const response = await fetch(new URL(name, assetBase));
      if (!response.ok) throw new Error(`Unable to load ${name}`);
      return response.text();
    })).then(([template, runtime, renderer]) => {
      const nonce = [...crypto.getRandomValues(new Uint8Array(16))].map((value) => value.toString(16).padStart(2, "0")).join("");
      const script = (source) => `<script nonce="${nonce}">${source.replace(/<\/script/gi, "<\\/script")}</script>`;
      const html = template
        .replace("script-src 'self'", `script-src 'nonce-${nonce}'`)
        .replace('<script src="./mermaid.min.js" defer></script>', "")
        .replace('<script src="./diagram.js" defer></script>', "")
        .replace("</body>", () => `${script(runtime)}${script(renderer)}</body>`);
      return URL.createObjectURL(new Blob([html], { type: "text/html" }));
    });
    return previewDocument;
  }

  function sendSource(frame) {
    frame.contentWindow?.postMessage({
      type: "iowb-mermaid-render",
      source: frame.getAttribute("data-mermaid-source") || "",
      dark: window.matchMedia("(prefers-color-scheme: dark)").matches,
    }, "*");
  }

  const visibleFrames = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      const frame = entry.target;
      visibleFrames.unobserve(entry.target);
      loadPreviewDocument().then((url) => {
        if (frame.isConnected) frame.src = url;
      }).catch(() => {
        const error = document.createElement("p");
        error.textContent = "Unable to load the offline Mermaid renderer.";
        const source = document.createElement("pre");
        source.textContent = frame.getAttribute("data-mermaid-source") || "";
        frame.srcdoc = error.outerHTML + source.outerHTML;
      });
    }
  });

  function bindFrames(root) {
    const frames = root.matches?.("iframe.mermaid-preview") ? [root] : [];
    frames.push(...root.querySelectorAll("iframe.mermaid-preview"));
    for (const frame of frames) {
      if (frame.dataset.mermaidBound) continue;
      frame.dataset.mermaidBound = "true";
      frame.addEventListener("load", () => sendSource(frame));
      visibleFrames.observe(frame);
    }
  }

  window.addEventListener("message", (event) => {
    if (!["iowb-mermaid-ready", "iowb-mermaid-height"].includes(event.data?.type)) return;
    const frame = [...document.querySelectorAll("iframe.mermaid-preview")]
      .find((candidate) => candidate.contentWindow === event.source);
    if (!frame) return;
    if (event.data.type === "iowb-mermaid-ready") {
      sendSource(frame);
    } else if (Number.isFinite(event.data.height)) {
      frame.style.height = `${Math.max(80, Math.min(5000, event.data.height))}px`;
    }
  });

  new MutationObserver((mutations) => {
    for (const mutation of mutations) {
      for (const node of mutation.addedNodes) {
        if (node.nodeType === Node.ELEMENT_NODE) bindFrames(node);
      }
    }
  }).observe(document.body, { childList: true, subtree: true });
  window.updateMermaidFrame = sendSource;
  window.matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
    document.querySelectorAll("iframe.mermaid-preview").forEach(sendSource);
  });
  bindFrames(document.body);
})();
