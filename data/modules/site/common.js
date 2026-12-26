// Shared client for the dashboard and catalog pages.
//
// Authentication is a cookie-backed session. The browser sends the HttpOnly
// session cookie automatically; pages never store or display API keys. Every
// request goes through /api; pages never touch SQLite.
(function () {
  "use strict";

  const state = {
    me: null,
  };

  let toast = null;

  function $(selector, root = document) {
    return root.querySelector(selector);
  }

  // Attach the session cookie automatically (same-origin fetch). The token is
  // never read from localStorage, so a leaked page cannot exfiltrate it.
  function authHeaders() {
    return { Accept: "application/json" };
  }

  // Central fetch wrapper: parses JSON/text, throws an Error carrying the HTTP
  // status and response body for non-2xx or { ok:false } responses.
  async function api(path, options = {}) {
    // Close the connection after API calls: a stale keepalive socket can
    // stall module calls in the browser.
    const headers = { ...authHeaders(), Connection: "close", ...(options.headers || {}) };
    if (options.body && !headers["Content-Type"]) {
      headers["Content-Type"] = "application/json";
    }
    const response = await fetch(`/api${path}`, {
      ...options,
      headers,
      credentials: "same-origin",
    });
    const text = await response.text();
    let data = {};
    if (text) {
      try {
        data = JSON.parse(text);
      } catch {
        data = { ok: false, error: text };
      }
    }
    if (!response.ok || data.ok === false) {
      const error = new Error(data.error || `HTTP ${response.status}`);
      error.status = response.status;
      error.data = data;
      throw error;
    }
    return data;
  }

  function setStatus(node, message, tone = "") {
    if (!node) return;
    node.textContent = message;
    node.className = tone ? `hint ${tone}` : "hint";
  }

  // Log in with username/password. The server sets the HttpOnly session
  // cookie; the response identity is cached in memory only.
  async function login(username, password) {
    const data = await api("/login", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    });
    state.me = data.user || {
      username: data.username || data.label,
      label: data.label || data.username,
      scopes: data.scopes || [],
      user_id: data.user_id ?? null,
    };
    return data;
  }

  // End the server-side session and clear in-memory identity. The browser
  // drops the cookie via the server's Max-Age=0 Set-Cookie header.
  async function logout() {
    if (state.me) {
      try {
        await api("/logout", { method: "POST" });
      } catch {
        // A stale session may already be invalid; clear local state anyway.
      }
    }
    state.me = null;
  }

  // Non-blocking status toast; errors are the default, successes use "ok".
  // An optional {label, href} renders an inline link inside the toast.
  function notify(message, tone = "error", link = null) {
    if (!toast) {
      toast = el("div", "toast");
      toast.setAttribute("role", "status");
      document.body.appendChild(toast);
    }
    toast.replaceChildren(document.createTextNode(message));
    if (link && link.href) {
      const anchor = el("a", null, link.label || "Open");
      anchor.href = link.href;
      toast.appendChild(document.createTextNode(" "));
      toast.appendChild(anchor);
    }
    toast.className = `toast ${tone}`.trim();
    requestAnimationFrame(() => toast.classList.add("show"));
    clearTimeout(toast.timer);
    toast.timer = setTimeout(() => toast.classList.remove("show"), link ? 6500 : 4200);
  }

  // Resolve the current session's identity, or null when logged out/invalid.
  async function identity() {
    try {
      state.me = await api("/me");
      return state.me;
    } catch {
      state.me = null;
      return null;
    }
  }

  function hasScope(scope) {
    return Boolean(state.me && state.me.scopes && state.me.scopes.includes(scope));
  }

  // Redirect to the standalone login screen when the caller has no session.
  async function requireLogin() {
    const me = await identity();
    if (!me) {
      const next = encodeURIComponent(`${location.pathname}${location.search}`);
      window.location.replace(`/login?next=${next}`);
      return null;
    }
    return me;
  }

  // Hide admin-only navigation entries for regular users so they are not sent
  // to a page whose controls are hidden.
  function bindNav(me) {
    const adminLinks = document.querySelectorAll('.nav a[data-admin-only]');
    for (const link of adminLinks) {
      link.hidden = !(me && me.scopes && me.scopes.includes("admin"));
    }
  }

  // Refresh the shared header auth area: a logout button when signed in, or a
  // login link when anonymous. Safe to call on every page.
  async function bindAuth() {
    const me = await identity();
    bindNav(me);
    const auth = $("#auth");
    if (auth) {
      auth.replaceChildren();
      if (me) {
        auth.appendChild(el("span", "muted", `Signed in as ${me.label || me.username || me.user_id}`));
        const logoutButton = el("button", "ghost", "Log out");
        logoutButton.type = "button";
        logoutButton.addEventListener("click", async () => {
          await logout();
          bindAuth();
        });
        auth.appendChild(logoutButton);
      } else {
        const next = encodeURIComponent(`${location.pathname}${location.search}`);
        const loginLink = el("a", "button", "Log in");
        loginLink.href = `/login?next=${next}`;
        auth.appendChild(loginLink);
        const registerLink = el("a", "button ghost", "Create account");
        registerLink.href = "/register";
        auth.appendChild(registerLink);
      }
    }
    return me;
  }

  // Load public modules plus this account's subscriptions in parallel.
  async function loadCatalog() {
    const me = await identity();
    const subscriptionsPromise = me
      ? api("/subscriptions").catch((error) => {
          if (error.status === 401 || error.status === 403) return { subscriptions: [] };
          throw error;
        })
      : Promise.resolve({ subscriptions: [] });

    const [subscriptionsData, modulesData] = await Promise.all([
      subscriptionsPromise,
      api("/modules"),
    ]);

    return {
      modules: modulesData.modules || [],
      subscriptions: subscriptionsData.subscriptions || [],
      me,
    };
  }

  function emptyState(options = {}) {
    const box = el("div", "empty-state");
    if (options.eyebrow) box.appendChild(el("p", "eyebrow", options.eyebrow));
    box.appendChild(el("h2", null, options.title || "Nothing here yet."));
    if (options.body) box.appendChild(el("p", null, options.body));
    if (options.actions && options.actions.length > 0) {
      const row = el("div", "actions");
      for (const action of options.actions) row.appendChild(action);
      box.appendChild(row);
    }
    return box;
  }

  function actionLink(label, href, className = "button ghost") {
    const anchor = el("a", className, label);
    anchor.href = href;
    return anchor;
  }

  // Disable a submit/action button while a request is in flight and optionally
  // change its label; callers restore the original label in `finally`.
  function setBusy(button, busy, label) {
    if (!button) return;
    button.disabled = busy;
    if (label !== undefined) button.textContent = label;
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function labelFor(text, id) {
    const label = el("label", null, text);
    label.htmlFor = id;
    return label;
  }

  function pill(text, variant = "") {
    return el("span", `pill ${variant}`.trim(), text);
  }

  // Convert an inline call form's field values into the JSON args expected by
  // /api/modules/<name>/call.
  function parseCallField(field, input) {
    const t = field.type || "string";
    if (t === "boolean" || t === "bool") return Boolean(input.checked);
    if (t === "integer" || t === "int") return parseInt(input.value, 10);
    if (t === "number" || t === "float") return parseFloat(input.value);
    if (t === "json" || t === "object" || t === "array") {
      return input.value.trim() ? JSON.parse(input.value) : {};
    }
    return input.value;
  }

  // Inline caller for developer modules: no window.prompt, results stay on the
  // card so admins can see output and errors without leaving the page.
  function inlineCallForm(module, action, onCalled) {
    const details = el("details", "caller");
    const fn = action.function || action.id;
    details.appendChild(el("summary", null, action.label || action.id || fn));

    const form = el("form", "inline-call");
    const fields = action.fields || [];
    const idPrefix = `call-${module.name}-${fn}`.replace(/[^a-zA-Z0-9_-]/g, "_");
    for (const [index, field] of fields.entries()) {
      const id = `${idPrefix}-${index}`;
      const wrap = el("div", "call-field");
      const t = field.type || "string";
      let input;
      if (field.options && field.options.length > 0) {
        input = document.createElement("select");
        for (const opt of field.options) {
          const option = el("option", null, opt.label || opt.value);
          option.value = opt.value;
          input.appendChild(option);
        }
      } else if (t === "boolean" || t === "bool") {
        input = document.createElement("input");
        input.type = "checkbox";
        const check = el("label", "check");
        check.htmlFor = id;
        check.append(input, document.createTextNode(field.label || field.name));
        wrap.appendChild(check);
      } else {
        if (t === "json" || t === "object" || t === "array") {
          input = el("textarea");
          input.placeholder = "{}";
        } else {
          input = document.createElement("input");
          input.type = t === "integer" || t === "int" || t === "number" || t === "float" ? "number" : "text";
          if (input.type === "number") {
            input.step = t === "integer" || t === "int" ? "1" : "any";
          }
        }
        input.id = id;
        wrap.append(labelFor(field.label || field.name, id), input);
      }
      input.name = field.name;
      if (field.prompt) input.placeholder = field.prompt;
      form.appendChild(wrap);
    }

    const button = el("button", "ghost", "Run");
    button.type = "submit";
    form.appendChild(button);
    const result = el("pre", "call-result", "");
    result.hidden = true;

    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const args = {};
      try {
        for (const field of fields) {
          args[field.name] = parseCallField(field, form.elements.namedItem(field.name));
        }
      } catch (error) {
        result.hidden = false;
        result.className = "call-result error";
        result.textContent = `Invalid input: ${error.message}`;
        return;
      }
      setBusy(button, true, "Running...");
      try {
        const data = await api(`/modules/${encodeURIComponent(module.name)}/call`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ function: fn, args, frontend: "site" }),
        });
        const rendered = window.MusnsOutput
          ? MusnsOutput.render(data.data ?? data, module.name)
          : null;
        result.hidden = false;
        result.className = "call-result ok";
        if (rendered && rendered.querySelector(".feed-html, .output-text, .actions")) {
          result.replaceChildren(rendered);
        } else {
          result.textContent = JSON.stringify(data.data ?? data, null, 2);
        }
        notify(`Ran ${fn} on ${module.name}.`, "ok");
        if (onCalled) await onCalled(module);
      } catch (error) {
        result.hidden = false;
        result.className = "call-result error";
        result.textContent = error.message;
      } finally {
        setBusy(button, false, "Run");
      }
    });

    details.append(form, result);
    return details;
  }

  function moduleCard(options) {
    const {
      module,
      subscribed = false,
      manageable = false,
      callable = false,
      showFunctions = false,
      onSubscribe,
      onUnsubscribe,
      onRebuild,
      onRemove,
    } = options;

    const card = el("article", "module-card");
    card.dataset.module = module.name;

    const head = el("div", "card-head");
    const titleWrap = el("div");
    titleWrap.appendChild(el("h3", null, module.name));
    const badges = el("div", "badges");
    const kindVariant =
      module.kind === "input"
        ? "pill-input"
        : module.kind === "developer"
          ? "pill-developer"
          : module.kind === "puppet"
            ? "pill-puppet"
            : "pill-output";
    badges.appendChild(pill(module.kind, kindVariant));
    head.appendChild(titleWrap);
    head.appendChild(badges);
    card.appendChild(head);

    if (module.description) {
      card.appendChild(el("p", "description", module.description));
    }

    if (showFunctions) {
      if (module.functions && module.functions.length > 0) {
        const list = el("ul", "function-list");
        for (const fn of module.functions) {
          const item = el("li");
          item.appendChild(el("span", "fn-name", fn.name));
          if (fn.description) item.appendChild(el("span", "fn-desc", fn.description));
          list.appendChild(item);
        }
        card.appendChild(list);
      } else {
        card.appendChild(el("p", "hint", "No functions exposed."));
      }
    }



    const actions = el("div", "card-actions");

    if (module.kind === "input") {
      const action = el("button", subscribed ? "ghost" : "primary", subscribed ? "Unsubscribe" : "Subscribe");
      action.type = "button";
      if (!state.me) {
        action.addEventListener("click", () => {
          notify("Log in to subscribe.");
        });
      } else {
        action.addEventListener("click", async () => {
          action.disabled = true;
          try {
            if (subscribed && onUnsubscribe) {
              await onUnsubscribe(module);
            } else if (!subscribed && onSubscribe) {
              await onSubscribe(module);
            }
          } catch (error) {
            notify(error.message);
          } finally {
            action.disabled = false;
          }
        });
      }
      actions.appendChild(action);
    } else if (module.kind === "puppet") {
      actions.appendChild(el("span", "hint", "Manifest-only puppet: external API controls its state; it is never spawned."));
    } else if (module.kind === "developer") {
      actions.appendChild(el("span", "hint", "Developer-only module: runs on the server and is hidden from users."));
    } else {
      const open = el("a", "button secondary", "Open output");
      open.href = `/outputs/${encodeURIComponent(module.name)}/`;
      open.target = "_blank";
      open.rel = "noopener";
      actions.appendChild(open);
    }

    if (callable && (module.kind === "input" || module.kind === "developer")) {
      const callGroup = el("div", "call-actions");
      const callActions = module.ui && Array.isArray(module.ui.actions) && module.ui.actions.length
        ? module.ui.actions
        : (module.functions || []).map((fn) => ({
            id: fn.name,
            function: fn.name,
            label: fn.name,
            description: fn.description || "",
            fields: (fn.params || []).map((param) => ({
              name: param.name,
              label: param.label || param.name,
              type: param.type || "string",
              prompt: param.description || param.name,
              required: true,
            })),
          }));
      for (const action of callActions) {
        callGroup.appendChild(inlineCallForm(module, action, options.onCalled));
      }
      actions.appendChild(callGroup);
    }

    // Admin-only lifecycle actions. Kept behind manageability check; no
    // provenance labels are shown in the UI.
    if (manageable && (module.kind === "input" || module.kind === "developer")) {
      const manage = el("div", "manage-actions");

      const rebuild = el("button", "ghost", "Rebuild");
      rebuild.type = "button";
      rebuild.addEventListener("click", async () => {
        rebuild.disabled = true;
        try {
          if (onRebuild) await onRebuild(module);
        } catch (error) {
          notify(error.message);
        } finally {
          rebuild.disabled = false;
        }
      });

      const remove = el("button", "danger", "Remove");
      remove.type = "button";
      remove.title = `Remove ${module.name} and delete its source directory`;
      const cancelRemove = el("button", "ghost", "Keep");
      cancelRemove.type = "button";
      cancelRemove.hidden = true;
      let confirmTimer = null;
      const resetConfirm = () => {
        delete remove.dataset.confirm;
        remove.textContent = "Remove";
        cancelRemove.hidden = true;
        clearTimeout(confirmTimer);
      };
      cancelRemove.addEventListener("click", resetConfirm);
      remove.addEventListener("click", async () => {
        if (!remove.dataset.confirm) {
          remove.dataset.confirm = "1";
          remove.textContent = `Confirm remove ${module.name}?`;
          cancelRemove.hidden = false;
          clearTimeout(confirmTimer);
          confirmTimer = setTimeout(resetConfirm, 6000);
          return;
        }
        resetConfirm();
        remove.disabled = true;
        try {
          if (onRemove) await onRemove(module);
        } catch (error) {
          notify(error.message);
        } finally {
          remove.disabled = false;
        }
      });

      manage.appendChild(rebuild);
      manage.appendChild(remove);
      manage.appendChild(cancelRemove);
      actions.appendChild(manage);
    }

    card.appendChild(actions);
    return card;
  }

  function applyBranding(config) {
    const name = config.community_name || "muSνS";
    document.title = document.title.replace(/^μSνS/, name);
    document.querySelectorAll(".brand").forEach((brand) => {
      const label = brand.querySelector("span:last-child");
      if (label) label.textContent = name;
      const mark = brand.querySelector(".mark");
      if (config.logo && mark) {
        mark.textContent = "";
        const image = document.createElement("img");
        image.src = config.logo;
        image.alt = "";
        mark.appendChild(image);
      } else if (mark) {
        mark.textContent = "μ";
      }
    });
    if (config.accent_color && config.accent_color.startsWith("#") && config.accent_color.length === 7) {
      const value = config.accent_color.slice(1);
      const red = parseInt(value.slice(0, 2), 16);
      const green = parseInt(value.slice(2, 4), 16);
      const blue = parseInt(value.slice(4, 6), 16);
      const luminance = (0.2126 * red + 0.7152 * green + 0.0722 * blue) / 255;
      const root = document.documentElement.style;
      root.setProperty("--accent", config.accent_color);
      root.setProperty("--accent-text", luminance > 0.5 ? "#111" : "#fff");
    }
  }

  function applyI18n(dict) {
    document.querySelectorAll("[data-i18n]").forEach((el) => {
      const value = dict[el.dataset.i18n];
      if (value != null) el.textContent = value;
    });
    document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
      const value = dict[el.dataset.i18nPlaceholder];
      if (value != null) el.placeholder = value;
    });
    document.querySelectorAll("[data-i18n-aria]").forEach((el) => {
      const value = dict[el.dataset.i18nAria];
      if (value != null) el.setAttribute("aria-label", value);
    });
  }

  async function initCommunity() {
    try {
      const config = await api("/config");
      applyBranding(config);
      const language = config.language || "en";
      const load = async (path) => {
        const response = await fetch(path, { headers: { Accept: "application/json" } });
        return response.ok ? response.json() : null;
      };
      const dict = (await load(`/i18n/${encodeURIComponent(language)}.json`))
        || (await load("/i18n/en.json"));
      if (dict) applyI18n(dict);
    } catch {
      // The site still works without the config endpoint.
    }
  }

  initCommunity();

  window.Musns = {
    api,
    bindAuth,
    bindNav,
    identity,
    requireLogin,
    login,
    logout,
    hasScope,
    loadCatalog,
    emptyState,
    actionLink,
    notify,
    setBusy,
    moduleCard,
    el,
    pill,
    setStatus,
  };
})();