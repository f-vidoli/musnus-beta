// Output contract renderer for the site frontend.
//
// Input modules can emit three output modes in their `data`:
//   fallback         plain JSON (rendered as formatted text)
//   abstract         frontend-neutral description, parsed into site HTML here
//   output-dependent native payloads keyed by frontend name (`outputs.site`)
//
// This file owns the abstract -> site conversion and direct site rendering so
// feed cards, catalog call forms, and developer call forms share one parser.
(function () {
  "use strict";

  function esc(str) {
    return String(str ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function stripModuleCss(html) {
    return String(html ?? "")
      .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, "")
      .replace(/<link\b[^>]*>/gi, (tag) =>
        /rel\s*=\s*["']stylesheet["']/i.test(tag) ? "" : tag,
      )
      .replace(/\sstyle\s*=\s*"[^"]*"/g, "")
      .replace(/\sstyle\s*=\s*'[^']*'/g, "");
  }

  function unwrapDocument(html) {
    return stripModuleCss(html)
      .replace(/<!doctype html[^>]*>/i, "")
      .replace(/<html[^>]*>/i, "")
      .replace(/<\/html>/i, "")
      .replace(/<head[^>]*>/i, "")
      .replace(/<\/head>/i, "")
      .replace(/<body[^>]*>/i, "")
      .replace(/<\/body>/i, "");
  }

  // Inject module HTML directly into a card (no iframe). Script tags are
  // re-appended so inline/module scripts run in the site's origin.
  function injectHtml(container, html) {
    container.innerHTML = unwrapDocument(html);
    for (const script of [...container.querySelectorAll("script")]) {
      const src = script.getAttribute("src");
      const code = script.textContent;
      script.remove();
      if (src) {
        const next = document.createElement("script");
        next.src = src;
        if (script.async) next.async = true;
        if (script.defer) next.defer = true;
        container.appendChild(next);
      } else if (code && code.trim()) {
        const next = document.createElement("script");
        next.textContent = code;
        container.appendChild(next);
      }
    }
  }

  function modeOf(data, envelope) {
    const spec = envelope || (data && typeof data === "object" ? data.output : null);
    const mode = (spec && spec.mode) || (data && typeof data === "object" ? data.mode : "") || "";
    const normalized = String(mode).toLowerCase();
    if (normalized === "abstract" || (spec && spec.abstract) || (data && data.abstract)) {
      return "abstract";
    }
    if (
      normalized === "output-dependent" ||
      (spec && spec.outputs) ||
      (data && data.outputs)
    ) {
      return "output-dependent";
    }
    return "fallback";
  }

  function normalizeActions(actions) {
    if (!Array.isArray(actions)) return [];
    return actions
      .filter((a) => a && typeof a === "object")
      .map((a) => ({
        label: a.label || a.name || a.function || a.id || a.value || "Run",
        fn: a.function || a.name || a.id || "",
        args: a.args && typeof a.args === "object" ? a.args : {},
        value: a.value !== undefined ? a.value : null,
      }));
  }

  // Abstract -> site-specific payload. A module describes `kind`, `title`,
  // `body`/`html`, `reply`, and `actions`; this builds the HTML card.
  function abstractToSite(abstract) {
    const spec = abstract && typeof abstract === "object" ? abstract : {};
    const isHtml = spec.format === "html" || typeof spec.html === "string";
    let html;
    if (isHtml) {
      html = unwrapDocument(spec.html || spec.body || "");
    } else {
      const text = spec.body || spec.reply || "";
      html = text ? `<p>${esc(text)}</p>` : "";
      if (spec.title) html = `<h3>${esc(spec.title)}</h3>${html}`;
    }
    return {
      title: spec.title || "",
      format: "html",
      html,
      reply: spec.reply || "",
      actions: normalizeActions(spec.actions || spec.options),
      kind: spec.kind || "",
    };
  }

  function normalizeSitePayload(payload) {
    if (typeof payload === "string") return { format: "text", body: payload, actions: [] };
    if (!payload || typeof payload !== "object") return null;
    const isHtml = payload.format === "html" || typeof payload.html === "string";
    return {
      title: payload.title || "",
      format: isHtml ? "html" : "text",
      html: isHtml ? unwrapDocument(payload.html || payload.body || "") : "",
      body: payload.body || "",
      reply: payload.reply || "",
      actions: normalizeActions(payload.actions || payload.options),
    };
  }

  // Resolve any module call result into a site payload plus its output mode.
  function resolve(data, envelope) {
    const spec = envelope || (data && typeof data === "object" ? data.output : null);
    const mode = modeOf(data, spec);
    if (mode === "abstract") {
      const abstract = (spec && spec.abstract) || (data && data.abstract) || spec || {};
      return { mode, payload: abstractToSite(abstract) };
    }
    if (mode === "output-dependent") {
      const outputs = (spec && spec.outputs) || (data && data.outputs) || {};
      const chosen = spec && spec.frontend && spec.frontend !== "site"
        ? null
        : (outputs.site || (spec && spec.payload) || null);
      return { mode, payload: normalizeSitePayload(chosen) };
    }
    return { mode, payload: null };
  }

  function actionButton(moduleName, action) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "ghost";
    button.textContent = action.label;
    button.addEventListener("click", async () => {
      if (!window.Musns) return;
      button.disabled = true;
      try {
        const args = action.fn ? action.args : { value: action.value };
        const fn = action.fn || (moduleName ? "chat" : "");
        if (!fn) return;
        const result = await Musns.api(
          `/modules/${encodeURIComponent(moduleName)}/call?frontend=site`,
          {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ function: fn, args, frontend: "site" }),
          },
        );
        const next = render(result.data || result, moduleName);
        next.className = "output-card";
        button.closest(".output-card")?.replaceWith(next);
      } catch (error) {
        Musns.notify(error.message);
      } finally {
        button.disabled = false;
      }
    });
    return button;
  }

  // Render a normalized site payload as a DOM node.
  function renderPayload(payload, moduleName, mode = "output-dependent") {
    const wrap = document.createElement("div");
    wrap.className = `output-render output-${mode}`;

    if (!payload) {
      const pre = document.createElement("pre");
      pre.className = "call-result";
      pre.textContent = "No site output.";
      wrap.appendChild(pre);
      return wrap;
    }

    if (payload.title) {
      const title = document.createElement("h4");
      title.className = "output-title";
      title.textContent = payload.title;
      wrap.appendChild(title);
    }

    if (payload.format === "html" && payload.html) {
      const body = document.createElement("div");
      body.className = "feed-html";
      injectHtml(body, payload.html);
      wrap.appendChild(body);
    } else if (payload.body || payload.reply) {
      const body = document.createElement("p");
      body.className = "output-text";
      body.textContent = payload.reply || payload.body;
      wrap.appendChild(body);
    }

    if (payload.actions && payload.actions.length > 0 && moduleName) {
      const row = document.createElement("div");
      row.className = "actions";
      for (const action of payload.actions) row.appendChild(actionButton(moduleName, action));
      wrap.appendChild(row);
    }
    return wrap;
  }

  // Render a call result as a DOM node for the site UI.
  function render(data, moduleName) {
    const { mode, payload } = resolve(data);
    if (mode === "fallback" || !payload) {
      const wrap = document.createElement("div");
      wrap.className = "output-render output-fallback";
      const pre = document.createElement("pre");
      pre.className = "call-result";
      pre.textContent = JSON.stringify(data ?? null, null, 2);
      wrap.appendChild(pre);
      return wrap;
    }
    return renderPayload(payload, moduleName, mode);
  }

  window.MusnsOutput = {
    modeOf,
    abstractToSite,
    resolve,
    render,
    renderPayload,
    injectHtml,
    unwrapDocument,
    esc,
  };
})();
