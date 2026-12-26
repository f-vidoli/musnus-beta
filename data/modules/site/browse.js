// Catalog: every module, subscribe/unsubscribe, and admin rebuild/remove.
// The shared client handles the cookie session and module cards; this file owns
// loading, filtering, and the subscribed count.
(function () {
  "use strict";

  const grid = document.getElementById("module-grid");
  const count = document.getElementById("module-count");
  const search = document.getElementById("module-search");
  const tabs = document.getElementById("module-tabs");

  let modules = [];
  let subscribed = new Set();
  let me = null;
  let filter = "all";

  function renderError(message) {
    grid.innerHTML = "";
    grid.appendChild(Musns.emptyState({
      eyebrow: "Catalog",
      title: "Could not load modules.",
      body: message,
      actions: [
        Musns.actionLink("Dashboard", "/"),
        Musns.actionLink("Browse", "/browse"),
      ],
    }));
  }

  function render() {
    grid.innerHTML = "";
    const query = (search?.value || "").trim().toLowerCase();
    const visible = modules.filter((module) => {
      if (filter === "subscribed" && !subscribed.has(module.name)) return false;
      if (!query) return true;
      const text = [
        module.name,
        module.description,
        ...(module.functions || []).map((fn) => `${fn.name} ${fn.description || ""}`),
      ]
        .join(" ")
        .toLowerCase();
      return text.includes(query);
    });

    if (count) {
      count.textContent = modules.length
        ? `${visible.length} of ${modules.length} module${modules.length === 1 ? "" : "s"} · ${subscribed.size} subscribed`
        : "No modules available";
    }

    if (modules.length === 0) {
      const actions = [Musns.actionLink("Dashboard", "/")];
      if (Musns.hasScope("admin")) actions.push(Musns.actionLink("Developers", "/developers"));
      grid.appendChild(Musns.emptyState({
        eyebrow: "Catalog",
        title: "No modules available.",
        body: "The server has not registered any modules yet. An admin can add one from the Developers page.",
        actions,
      }));
      return;
    }

    if (visible.length === 0) {
      if (filter === "subscribed" && !query) {
        grid.appendChild(Musns.emptyState({
          eyebrow: "Catalog",
          title: "No subscriptions yet.",
          body: "Switch to All and subscribe to an input module to build your dashboard.",
          actions: [
            (() => {
              const showAll = Musns.el("button", "primary", "Show all modules");
              showAll.type = "button";
              showAll.addEventListener("click", () => setFilter("all"));
              return showAll;
            })(),
            Musns.actionLink("Dashboard", "/"),
          ],
        }));
        return;
      }
      const clear = Musns.el("button", "ghost", "Clear search");
      clear.type = "button";
      clear.addEventListener("click", () => {
        search.value = "";
        render();
      });
      grid.appendChild(Musns.emptyState({
        eyebrow: "Catalog",
        title: "No modules match that search.",
        body: "Try a different name or function name.",
        actions: [clear],
      }));
      return;
    }

    for (const module of visible) {
      grid.appendChild(Musns.moduleCard({
        module,
        subscribed: subscribed.has(module.name),
        manageable: Musns.hasScope("admin") && module.kind === "input",
        callable: false,
        showFunctions: false,
        onSubscribe: async (item) => {
          await Musns.api(`/subscriptions/${encodeURIComponent(item.name)}`, { method: "POST" });
          await load();
          Musns.notify("Subscribed —", "ok", { label: "Open Dashboard", href: "/" });
        },
        onUnsubscribe: async (item) => {
          await Musns.api(`/subscriptions/${encodeURIComponent(item.name)}`, { method: "DELETE" });
          await load();
        },
        onRebuild: async (item) => {
          await Musns.api(`/modules/${encodeURIComponent(item.name)}/update`, { method: "POST" });
          await load();
        },
        onRemove: async (item) => {
          await Musns.api(`/modules/${encodeURIComponent(item.name)}`, { method: "DELETE" });
          await load();
        },
      }));
    }
  }

  async function load() {
    try {
      const data = await Musns.loadCatalog();
      // Keep the user catalog limited to user-visible modules even for admins.
      modules = (data.modules || []).filter(
        (item) => item.kind !== "output" && item.kind !== "developer",
      );
      subscribed = new Set(data.subscriptions.map((item) => item.name));
      me = data.me;
      render();
    } catch (error) {
      renderError(error.message);
    }
  }

  function setFilter(next) {
    filter = next;
    if (tabs) {
      for (const tab of tabs.querySelectorAll("[data-filter]")) {
        tab.setAttribute("aria-selected", String(tab.dataset.filter === filter));
        tab.classList.toggle("active", tab.dataset.filter === filter);
      }
    }
    render();
  }

  if (search) {
    search.addEventListener("input", render);
  }
  if (tabs) {
    tabs.addEventListener("click", (event) => {
      const tab = event.target.closest("[data-filter]");
      if (tab) setFilter(tab.dataset.filter);
    });
  }

  Musns.bindAuth().then(() => load());
})();
