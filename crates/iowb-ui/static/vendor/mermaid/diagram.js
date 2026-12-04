(() => {
  let revision = 0;
  let previousHeight = 0;
  let latestSource = null;
  let latestDark = false;
  let renderedWidth = 0;
  let previousLayout = "";
  const diagram = document.getElementById("diagram");
  const canvas = document.getElementById("diagram-canvas");
  const hint = document.getElementById("diagram-hint");
  let diagramWidth = 0;
  let diagramHeight = 0;
  let scale = 1;
  let offsetX = 0;
  let offsetY = 0;
  let gesture = null;
  let lastTap = null;
  let mousePosition = null;

  function clampOffset(offset, contentSize, viewportSize) {
    return contentSize <= viewportSize ? (viewportSize - contentSize) / 2 : Math.max(viewportSize - contentSize, Math.min(0, offset));
  }

  function applyTransform() {
    offsetX = clampOffset(offsetX, diagramWidth * scale, diagram.clientWidth);
    offsetY = clampOffset(offsetY, diagramHeight * scale, diagram.clientHeight);
    canvas.style.transform = `translate(${offsetX}px, ${offsetY}px) scale(${scale})`;
    diagram.dataset.zoomed = String(scale > 1);
    reportHeight();
  }

  function zoomAt(nextScale, anchor, origin = anchor) {
    nextScale = Math.max(1, Math.min(8, nextScale));
    offsetX = anchor.x - (origin.x - offsetX) * nextScale / scale;
    offsetY = anchor.y - (origin.y - offsetY) * nextScale / scale;
    scale = nextScale;
    applyTransform();
  }

  function position(clientX, clientY) {
    const bounds = diagram.getBoundingClientRect();
    return { x: clientX - bounds.left, y: clientY - bounds.top };
  }

  function touchesInDiagram(event) {
    return [...event.touches].filter((touch) => diagram.contains(touch.target));
  }

  function touchGeometry(touches) {
    const first = touches[0];
    const second = touches[1] || first;
    return {
      center: position((first.clientX + second.clientX) / 2, (first.clientY + second.clientY) / 2),
      distance: Math.hypot(first.clientX - second.clientX, first.clientY - second.clientY),
    };
  }

  function beginGesture(touches, moved = false) {
    if (!touches.length) {
      gesture = null;
      return;
    }
    const geometry = touchGeometry(touches);
    gesture = { ...geometry, start: geometry.center, count: touches.length, moved: moved || touches.length > 1 };
    if (touches.length > 1) lastTap = null;
  }

  diagram.addEventListener("touchstart", (event) => {
    if (!diagramWidth) return;
    const touches = touchesInDiagram(event);
    beginGesture(touches);
    if (touches.length) event.preventDefault();
  }, { passive: false });

  diagram.addEventListener("touchmove", (event) => {
    if (!gesture) return;
    const touches = touchesInDiagram(event);
    if (!touches.length) return;
    event.preventDefault();
    if (touches.length !== gesture.count) {
      beginGesture(touches, true);
      return;
    }
    const current = touchGeometry(touches);
    const movement = Math.hypot(current.center.x - gesture.start.x, current.center.y - gesture.start.y);
    gesture.moved ||= movement > 6;
    if (gesture.moved) lastTap = null;
    if (touches.length > 1) {
      zoomAt(gesture.distance > 0 ? scale * current.distance / gesture.distance : scale, current.center, gesture.center);
    } else {
      offsetX += current.center.x - gesture.center.x;
      offsetY += current.center.y - gesture.center.y;
      applyTransform();
    }
    gesture = { ...current, start: gesture.start, count: touches.length, moved: gesture.moved };
  }, { passive: false });

  diagram.addEventListener("touchend", (event) => {
    const touches = touchesInDiagram(event);
    if (gesture && !gesture.moved && !touches.length) {
      const now = performance.now();
      const point = gesture.center;
      if (lastTap && now - lastTap.time < 300 && Math.hypot(point.x - lastTap.x, point.y - lastTap.y) < 32) {
        event.preventDefault();
        zoomAt(scale > 1 ? 1 : 2.5, point);
        lastTap = null;
      } else {
        lastTap = { ...point, time: now };
      }
    }
    beginGesture(touches, true);
  }, { passive: false });
  diagram.addEventListener("touchcancel", () => {
    gesture = null;
    lastTap = null;
  });

  diagram.addEventListener("dblclick", (event) => {
    if (!diagramWidth) return;
    event.preventDefault();
    zoomAt(scale > 1 ? 1 : 2.5, position(event.clientX, event.clientY));
  });
  diagram.addEventListener("pointerdown", (event) => {
    if (event.pointerType !== "mouse" || event.button !== 0 || scale === 1) return;
    event.preventDefault();
    mousePosition = position(event.clientX, event.clientY);
    diagram.setPointerCapture(event.pointerId);
  });
  diagram.addEventListener("pointermove", (event) => {
    if (!mousePosition || event.pointerType !== "mouse") return;
    const current = position(event.clientX, event.clientY);
    offsetX += current.x - mousePosition.x;
    offsetY += current.y - mousePosition.y;
    mousePosition = current;
    applyTransform();
  });
  diagram.addEventListener("lostpointercapture", () => { mousePosition = null; });
  diagram.addEventListener("wheel", (event) => {
    if (!diagramWidth || (!event.ctrlKey && !event.metaKey)) return;
    event.preventDefault();
    zoomAt(scale * Math.exp(-event.deltaY * 0.01), position(event.clientX, event.clientY));
  }, { passive: false });
  diagram.addEventListener("keydown", (event) => {
    if (!diagramWidth || !["+", "=", "-", "0"].includes(event.key)) return;
    event.preventDefault();
    zoomAt(event.key === "0" ? 1 : scale * (event.key === "-" ? 0.8 : 1.25), { x: diagram.clientWidth / 2, y: diagram.clientHeight / 2 });
  });

  function fitDiagram() {
    const svg = canvas.querySelector("svg");
    const bounds = svg.viewBox.baseVal;
    const width = bounds.width || svg.getBoundingClientRect().width;
    const height = bounds.height || svg.getBoundingClientRect().height;
    const fit = Math.min(diagram.clientWidth / Math.max(1, width), 480 / Math.max(1, height), 1);
    diagramWidth = Math.max(1, width * fit);
    diagramHeight = Math.max(1, height * fit);
    canvas.style.width = `${diagramWidth}px`;
    canvas.style.height = `${diagramHeight}px`;
    diagram.style.height = `${diagramHeight}px`;
    scale = 1;
    offsetX = 0;
    offsetY = 0;
    gesture = null;
    lastTap = null;
    hint.hidden = false;
    applyTransform();
  }

  function reportHeight() {
    const height = Math.max(80, Math.ceil(document.body.getBoundingClientRect().height));
    const bounds = diagram.getBoundingClientRect();
    const metrics = `${height}:${Math.floor(bounds.top + window.scrollY)}:${Math.ceil(bounds.bottom + window.scrollY)}:${scale > 1 ? 1 : 0}`;
    if (metrics !== previousLayout) {
      previousLayout = metrics;
      document.title = `iowb-mermaid-layout-${metrics}`;
    }
    if (height === previousHeight) return;
    previousHeight = height;
    if (parent !== window) parent.postMessage({ type: "iowb-mermaid-height", height }, "*");
  }

  window.renderWorkbenchMermaid = async (source, dark) => {
    latestSource = source;
    latestDark = dark;
    const width = document.documentElement.clientWidth;
    if (width < 1) return;
    renderedWidth = width;
    const current = ++revision;
    const error = document.getElementById("error");
    const details = document.getElementById("source-details");
    document.documentElement.dataset.dark = String(Boolean(dark));
    document.getElementById("source").textContent = String(source);
    error.hidden = true;
    details.open = false;
    try {
      if (typeof source !== "string" || source.length > 50000) throw new Error("Diagram exceeds the 50,000-character preview limit.");
      mermaid.initialize({
        startOnLoad: false,
        securityLevel: "strict",
        theme: dark ? "dark" : "default",
        suppressErrorRendering: true,
        maxTextSize: 50000,
        maxEdges: 500,
        flowchart: { htmlLabels: false },
      });
      const result = await mermaid.render(`iowb-diagram-${current}`, source);
      if (current !== revision) return;
      canvas.innerHTML = result.svg;
      fitDiagram();
    } catch (failure) {
      if (current !== revision) return;
      canvas.replaceChildren();
      canvas.removeAttribute("style");
      diagram.style.height = "";
      diagramWidth = 0;
      scale = 1;
      diagram.dataset.zoomed = "false";
      hint.hidden = true;
      error.textContent = `Unable to render Mermaid: ${failure.message || String(failure)}`;
      error.hidden = false;
      details.open = true;
    }
    reportHeight();
  };

  window.addEventListener("message", (event) => {
    if (event.source !== parent || event.data?.type !== "iowb-mermaid-render") return;
    window.renderWorkbenchMermaid(event.data.source, event.data.dark);
  });
  new ResizeObserver(reportHeight).observe(document.body);
  window.addEventListener("resize", () => {
    if (latestSource !== null && document.documentElement.clientWidth !== renderedWidth) {
      window.renderWorkbenchMermaid(latestSource, latestDark);
    }
  });
  if (parent !== window) parent.postMessage({ type: "iowb-mermaid-ready" }, "*");
})();
