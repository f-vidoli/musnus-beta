// Client for the dashboard: render the caller's personalized feed only.
//
// The feed is the one place entries from subscribed modules appear. It
// requires a session; anonymous visitors are sent to /login by the page. The
// API also returns a public list, but the dashboard intentionally does not
// show a separate public feed.
(function () {
  "use strict";

  const feedList = document.getElementById("personalized-feed");
  const status = document.getElementById("feed-status");
  const refresh = document.getElementById("refresh");
  const linkBtn = document.getElementById("telegram-link-btn");
  const linkStatus = document.getElementById("telegram-link-status");

  let lastSignature = null;
  let pendingSignature = null;
  let lastUserId = undefined;
  let botUsername = "";
  let linkTimer = null;
  let linkExpiresAt = 0;

  // Module HTML injection is shared with the output renderer so feed cards and
  // inline call results strip module CSS and re-run scripts identically.
  function injectHtml(container, html) {
    if (window.MusnsOutput) {
      MusnsOutput.injectHtml(container, html);
      return;
    }
    container.textContent = html || "";
  }

  function entryCard(item) {
    const card = document.createElement("article");
    card.className = "feed-entry";

    const head = document.createElement("div");
    head.className = "card-head";
    const title = document.createElement("h3");
    title.textContent = item.title || item.module || "Untitled entry";
    const meta = document.createElement("span");
    meta.className = "muted";
    meta.textContent = item.module ? `from ${item.module}` : "module";
    head.append(title, meta);

    let body;
    if (item.output && window.MusnsOutput && MusnsOutput.modeOf(item.body, item.output) !== "fallback") {
      const resolved = MusnsOutput.resolve(item.body, item.output);
      body = MusnsOutput.renderPayload(resolved.payload, item.module, resolved.mode);
    } else if (item.format === "html") {
      body = document.createElement("div");
      body.className = "feed-html";
      body.title = item.title || "module page";
      injectHtml(body, item.body || "");
    } else {
      body = document.createElement("pre");
      body.className = "feed-body";
      body.textContent = item.body || "No content.";
    }

    const footer = document.createElement("p");
    footer.className = "hint";
    footer.textContent = item.published_at
      ? `published ${new Date(item.published_at * 1000).toLocaleString()}`
      : "";

    card.append(head, body, footer);
    return card;
  }

  function loginAction(label = "Log in") {
    const next = encodeURIComponent(`${location.pathname}${location.search}`);
    const link = document.createElement("a");
    link.className = "button";
    link.href = `/login?next=${next}`;
    link.textContent = label;
    return link;
  }

  function browseAction(label = "Browse modules") {
    const link = document.createElement("a");
    link.className = "button ghost";
    link.href = "/browse";
    link.textContent = label;
    return link;
  }

  function moduleActions(sub) {
    if (sub.ui && Array.isArray(sub.ui.actions) && sub.ui.actions.length) {
      return sub.ui.actions;
    }
    return (sub.functions || []).map((fn) => ({
      id: fn.name,
      function: fn.name,
      label: fn.name,
      fields: fn.params || [],
    }));
  }

  function emptyModuleCard(sub) {
    const card = Musns.el("article", "feed-entry pending-module");
    const head = Musns.el("div", "card-head");
    head.append(
      Musns.el("h3", null, sub.name),
      Musns.el("span", "muted", "subscribed · no entries yet"),
    );
    card.appendChild(head);
    if (sub.description) card.appendChild(Musns.el("p", "description", sub.description));

    const actions = moduleActions(sub);
    const quick = actions.filter((a) => !(a.fields && a.fields.length)).slice(0, 3);
    if (quick.length > 0) {
      card.appendChild(Musns.el("p", "hint", "Trigger an action to publish your first entry:"));
      const row = Musns.el("div", "actions");
      for (const action of quick) {
        const fn = action.function || action.id;
        const button = Musns.el("button", "secondary", action.label || fn);
        button.type = "button";
        button.addEventListener("click", async () => {
          Musns.setBusy(button, true, "Publishing...");
          try {
            await Musns.api(`/modules/${encodeURIComponent(sub.name)}/call`, {
              method: "POST",
              headers: { "Content-Type": "application/json" },
              body: JSON.stringify({ function: fn, args: {} }),
            });
            Musns.notify(`Published from ${sub.name}.`, "ok");
            await load(true);
          } catch (error) {
            Musns.notify(error.message);
          } finally {
            Musns.setBusy(button, false, action.label || fn);
          }
        });
        row.appendChild(button);
      }
      card.appendChild(row);
    } else {
      card.appendChild(
        Musns.el(
          "p",
          "hint",
          "Call one of its functions from Browse or the Telegram bot to publish an entry.",
        ),
      );
    }
    return card;
  }

  function renderEmpty(subscriptions) {
    if (subscriptions.length > 0) {
      const intro = Musns.el("article", "empty-state");
      intro.append(
        Musns.el("p", "eyebrow", "Feed"),
        Musns.el("h2", null, "No entries yet."),
        Musns.el(
          "p",
          null,
          "You are subscribed to the modules below. Run a quick action to publish your first entry.",
        ),
      );
      feedList.appendChild(intro);
      for (const sub of subscriptions) feedList.appendChild(emptyModuleCard(sub));
      return;
    }
    const empty = Musns.el("article", "empty-state");
    const actions = Musns.el("div", "actions");
    actions.appendChild(browseAction());
    empty.append(
      Musns.el("p", "eyebrow", "Feed"),
      Musns.el("h2", null, "No entries yet."),
      Musns.el("p", null, "Subscribe to an input module, then call one of its functions to publish an entry."),
      actions,
    );
    feedList.appendChild(empty);
  }

  function render(items, subscriptions) {
    if (!feedList) return;
    feedList.replaceChildren();
    if (!items || items.length === 0) {
      renderEmpty(subscriptions);
      return;
    }
    for (const item of items) feedList.appendChild(entryCard(item));

    // A subtle hint for subscribed modules that have not published anything.
    const active = new Set(items.map((item) => item.module));
    const waiting = subscriptions.filter((sub) => !active.has(sub.name));
    if (waiting.length > 0) {
      const hint = Musns.el("p", "hint", `Waiting for entries from: ${waiting.map((s) => s.name).join(", ")}`);
      feedList.appendChild(hint);
    }
  }

  // Only signed-in, user-visible input modules belong in the actionable state.
  function pendingSubscriptions(raw) {
    return (raw || []).filter(
      (sub) => sub.kind === "input" && !sub.developer && !sub.puppet,
    );
  }

  function signatureFor(items, subscriptions) {
    return JSON.stringify({
      items: (items || []).map((item) => [item.id, item.published_at, item.module]),
      subs: subscriptions.map((sub) => [sub.name, moduleActions(sub).map((a) => a.id || a.function)]),
    });
  }

  function hasActiveEditor() {
    const active = document.activeElement;
    return Boolean(
      active &&
        feedList &&
        feedList.contains(active) &&
        (active.matches("input, textarea, select, [contenteditable='true']") ||
          active.isContentEditable),
    );
  }

  function setStatus(text) {
    if (status) status.textContent = text;
  }

  async function load(force = false) {
    try {
      const me = await Musns.identity();
      if (lastUserId !== (me ? me.user_id : null)) {
        lastUserId = me ? me.user_id : null;
        Musns.bindAuth();
      }
      if (!me) {
        const sig = "anonymous";
        if (!force && lastSignature === sig) return;
        lastSignature = sig;
        pendingSignature = null;
        renderListGuest();
        setStatus("Sign in to load your feed.");
        return;
      }

      const [data, subsData] = await Promise.all([
        Musns.api("/feed"),
        Musns.api("/subscriptions").catch(() => ({ subscriptions: [] })),
      ]);
      const items = data.personalized || [];
      const subscriptions = pendingSubscriptions(subsData.subscriptions);
      const signature = signatureFor(items, subscriptions);

      // Never wipe the DOM when the payload has not changed: this avoids
      // re-executing embedded module scripts every 5 seconds.
      if (!force && signature === lastSignature) {
        setStatus(`Updated ${new Date().toLocaleTimeString()}`);
        return;
      }
      // A module's HTML card can contain forms. Defer the update while the
      // user is typing so their input and output are never destroyed.
      if (hasActiveEditor()) {
        pendingSignature = signature;
        setStatus("Paused while editing");
        return;
      }
      pendingSignature = null;
      lastSignature = signature;
      render(items, subscriptions);
      setStatus(`Updated ${new Date().toLocaleTimeString()}`);
    } catch (error) {
      setStatus(`Failed to load feed: ${error.message}`);
      if (feedList && !hasActiveEditor()) feedList.replaceChildren();
      Musns.bindAuth();
    }
  }

  function renderListGuest() {
    if (!feedList) return;
    const empty = Musns.el("article", "empty-state");
    const actions = Musns.el("div", "actions");
    actions.appendChild(loginAction());
    empty.append(
      Musns.el("p", "eyebrow", "Feed"),
      Musns.el("h2", null, "Sign in to see your feed."),
      Musns.el("p", null, "Your subscriptions show up here after you sign in."),
      actions,
    );
    feedList.replaceChildren(empty);
  }

  // Resume a deferred refresh as soon as focus leaves an editable field in the
  // feed (e.g. the user clicks out of a card's note form).
  if (feedList) {
    feedList.addEventListener("focusout", () => {
      if (pendingSignature && pendingSignature !== lastSignature) {
        setTimeout(() => {
          if (!hasActiveEditor()) load();
        }, 0);
      }
    });
  }

  // --- Sync Telegram ------------------------------------------------------

  function copyText(text) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise((resolve, reject) => {
      const area = document.createElement("textarea");
      area.value = text;
      area.setAttribute("readonly", "");
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      const ok = document.execCommand("copy");
      area.remove();
      if (ok) resolve();
      else reject(new Error("clipboard unavailable"));
    });
  }

  function formatCountdown(seconds) {
    const mins = Math.floor(Math.max(0, seconds) / 60);
    const secs = Math.max(0, seconds) % 60;
    return `${mins}:${String(secs).padStart(2, "0")}`;
  }

  function renderLinkCountdown(countdownNode, copyButton, telegramLink) {
    const remaining = Math.max(0, linkExpiresAt - Math.floor(Date.now() / 1000));
    countdownNode.textContent = formatCountdown(remaining);
    if (remaining === 0) {
      clearInterval(linkTimer);
      linkTimer = null;
      Musns.setStatus(linkStatus, "Code expired — click Sync Telegram for a new one.", "error");
      if (copyButton) copyButton.disabled = true;
      if (telegramLink) telegramLink.hidden = true;
    }
  }

  function showLinkCode(data) {
    clearInterval(linkTimer);
    linkExpiresAt = Math.floor(Date.now() / 1000) + (data.expires_in || 600);
    const command = `/link ${data.code}`;
    linkStatus.hidden = false;
    linkStatus.className = "hint ok link-box";
    linkStatus.replaceChildren();

    const line = Musns.el("div", "row");
    line.append(
      document.createTextNode("Send "),
      Musns.el("code", null, command),
      document.createTextNode(" to the Telegram bot — "),
    );
    const countdownNode = Musns.el("strong", null, "");
    line.append(countdownNode, document.createTextNode(" left"));
    linkStatus.appendChild(line);

    const actions = Musns.el("div", "actions");
    const copyButton = Musns.el("button", "ghost", "Copy command");
    copyButton.type = "button";
    copyButton.addEventListener("click", async () => {
      try {
        await copyText(command);
        copyButton.textContent = "Copied!";
        setTimeout(() => {
          copyButton.textContent = "Copy command";
        }, 1500);
      } catch {
        Musns.setStatus(linkStatus, "Copy failed — select the code above manually.", "error");
      }
    });
    actions.appendChild(copyButton);

    let telegramLink = null;
    if (botUsername) {
      telegramLink = Musns.el("a", "button", "Open Telegram");
      telegramLink.href = `https://t.me/${encodeURIComponent(botUsername)}?start=link_${encodeURIComponent(data.code)}`;
      telegramLink.target = "_blank";
      telegramLink.rel = "noopener";
      actions.appendChild(telegramLink);
    }
    linkStatus.appendChild(actions);
    linkStatus.appendChild(
      Musns.el("p", "hint", "One-time use. You can also paste the command into Telegram directly."),
    );

    renderLinkCountdown(countdownNode, copyButton, telegramLink);
    linkTimer = setInterval(
      () => renderLinkCountdown(countdownNode, copyButton, telegramLink),
      1000,
    );
  }

  // Public bootstrap hint tells us the configured bot username for one-click
  // `t.me/<bot>?start=link_<code>` deep links, without exposing any secret.
  Musns.api("/bootstrap")
    .then((data) => {
      botUsername = typeof data.bot_username === "string" ? data.bot_username.trim() : "";
    })
    .catch(() => {});

  if (linkBtn && linkStatus) {
    linkBtn.addEventListener("click", async () => {
      Musns.setBusy(linkBtn, true, "Generating...");
      try {
        showLinkCode(await Musns.api("/link/code", { method: "POST" }));
      } catch (error) {
        clearInterval(linkTimer);
        linkTimer = null;
        linkStatus.hidden = false;
        Musns.setStatus(linkStatus, error.message, "error");
      } finally {
        Musns.setBusy(linkBtn, false, "Sync Telegram");
      }
    });
  }

  if (refresh) refresh.addEventListener("click", () => load(true));
  load();
  setInterval(() => load(), 5000);
})();
