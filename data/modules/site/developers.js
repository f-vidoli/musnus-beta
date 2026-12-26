// Developer install flow: repository/archive URL, optional subdirectory, status.
(function () {
  "use strict";

  const form = document.getElementById("install-form");
  const status = document.getElementById("install-status");
  const urlInput = document.getElementById("install-url");
  const subdirInput = document.getElementById("install-subdir");
  let me = null;

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const url = urlInput.value.trim();
    const subdir = subdirInput.value.trim();

    if (!url) {
      Musns.setStatus(status, "Enter a repository URL.", "error");
      return;
    }
    if (!me) {
      Musns.setStatus(status, "Sign in to install modules.", "error");
      return;
    }

    const button = form.querySelector('button[type="submit"]');
    Musns.setBusy(button, true, "Installing...");
    Musns.setStatus(status, "Installing...", "");
    const payload = subdir ? { url, subdir } : { url };
    try {
      await Musns.api("/modules/install", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
      });
      urlInput.value = "";
      subdirInput.value = "";
      Musns.setStatus(status, "Installed.", "ok");
      await loadHiddenModules();
    } catch (error) {
      Musns.setStatus(status, error.message, "error");
    } finally {
      Musns.setBusy(button, false, "Install");
    }
  });

  const hiddenSection = document.getElementById("hidden-modules-section");
  const hiddenGrid = document.getElementById("hidden-module-grid");
  const adminNotice = document.getElementById("admin-notice");
  const installCard = document.getElementById("install-card");

  function formatAgo(seconds) {
    if (!seconds) return "just now";
    const delta = Math.max(0, Math.floor(Date.now() / 1000) - seconds);
    if (delta < 60) return `${delta}s ago`;
    if (delta < 3600) return `${Math.floor(delta / 60)}m ago`;
    if (delta < 86400) return `${Math.floor(delta / 3600)}h ago`;
    return `${Math.floor(delta / 86400)}d ago`;
  }

  // Status block fed by /api/modules/<name>/invocations, including timeouts.
  function statusBlock(info) {
    const box = Musns.el("div", "module-status");
    if (!info) {
      box.appendChild(Musns.pill("status unavailable", "pill-muted"));
      return box;
    }
    const statusLabels = {
      never: ["never run", "pill-muted"],
      ok: ["last run ok", "pill-input"],
      failed: ["last run failed", "pill-developer"],
      timed_out: ["last run timed out", "pill-developer"],
    };
    const [label, variant] = statusLabels[info.status] || statusLabels.never;
    box.appendChild(Musns.pill(label, variant));
    box.appendChild(Musns.el("span", "hint", ` · ${info.total} run${info.total === 1 ? "" : "s"}, ${info.failures} failed`));
    if (info.last_run) {
      const last = info.last_run;
      const line = `${last.function_name} · ${formatAgo(last.created_at)}`;
      box.appendChild(Musns.el("p", "hint", line));
      if (last.error) box.appendChild(Musns.el("p", "hint error", last.error));
    }
    if (Array.isArray(info.invocations) && info.invocations.length > 0) {
      const details = Musns.el("details", "invocations");
      details.appendChild(Musns.el("summary", null, "Recent runs"));
      const list = Musns.el("ul", "invocation-list");
      for (const run of info.invocations) {
        const item = Musns.el("li", null,
          `${run.ok ? "✓" : run.timed_out ? "⏱" : "✗"} ${run.function_name} · ${formatAgo(run.created_at)}${run.error ? ` — ${run.error}` : ""}`,
        );
        list.appendChild(item);
      }
      details.appendChild(list);
      box.appendChild(details);
    }
    return box;
  }

  async function loadHiddenModules() {
    if (!hiddenSection || !hiddenGrid) return;
    if (!Musns.hasScope("admin")) {
      hiddenSection.hidden = true;
      return;
    }
    try {
      const data = await Musns.api("/modules");
      const hidden = (data.modules || []).filter(
        (item) => item.kind === "developer" || item.kind === "output",
      );
      const developerModules = hidden.filter((item) => item.kind === "developer");
      const statuses = await Promise.all(
        developerModules.map((item) =>
          Musns.api(`/modules/${encodeURIComponent(item.name)}/invocations`).catch(() => null),
        ),
      );
      hiddenGrid.replaceChildren();
      hiddenSection.hidden = false;
      if (hidden.length === 0) {
        hiddenGrid.appendChild(Musns.el("p", "hint", "No developer or output modules registered."));
        return;
      }
      for (const module of hidden) {
        let card;
        card = Musns.moduleCard({
          module,
          manageable: module.kind === "developer",
          callable: module.kind === "developer",
          onRebuild: async (item) => {
            await Musns.api(`/modules/${encodeURIComponent(item.name)}/update`, { method: "POST" });
            await loadHiddenModules();
          },
          onRemove: async (item) => {
            await Musns.api(`/modules/${encodeURIComponent(item.name)}`, { method: "DELETE" });
            await loadHiddenModules();
          },
          onCalled: async (item) => {
            const info = await Musns.api(
              `/modules/${encodeURIComponent(item.name)}/invocations`,
            ).catch(() => null);
            card.querySelector(".module-status")?.replaceWith(statusBlock(info));
          },
        });
        if (module.kind === "developer") {
          const idx = developerModules.findIndex((item) => item.name === module.name);
          card.appendChild(statusBlock(statuses[idx]));
        }
        hiddenGrid.appendChild(card);
      }
    } catch {
      hiddenSection.hidden = true;
    }
  }

  Musns.bindAuth().then((current) => {
    me = current;
    const admin = Musns.hasScope("admin");
    if (adminNotice) adminNotice.hidden = admin;
    if (installCard) installCard.hidden = !admin;
    if (!admin) {
      hiddenSection.hidden = true;
      return;
    }
    if (!me) Musns.setStatus(status, "Sign in to install modules.", "");
    loadHiddenModules();
  });
})();
