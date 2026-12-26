/*
 * muSnuS frontend SDK.
 *
 * Include with <script src="/sdk/musns.js"></script>. All calls use the
 * session cookie; call() sends X-Musns-Frontend so output-dependent modules
 * can choose the right output. Set musns.frontend = "<name>" before calling.
 */
(function (global) {
  "use strict";

  const api = async (path, options = {}) => {
    const headers = { Accept: "application/json", ...(options.headers || {}) };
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
      throw new Error(data.error || `HTTP ${response.status}`);
    }
    return data;
  };

  async function requireLogin() {
    try {
      await me();
    } catch {
      global.location.href = "/login";
      throw new Error("login required");
    }
  }

  function me() {
    return api("/me");
  }

  function feed() {
    return api("/feed");
  }

  function modules() {
    return api("/modules");
  }

  function call(module, functionName, args) {
    return api(`/modules/${encodeURIComponent(module)}/call`, {
      method: "POST",
      headers: { "X-Musns-Frontend": global.musns?.frontend || "site" },
      body: JSON.stringify({ function: functionName, args: args || {} }),
    });
  }

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function render(node, result, module, functionName) {
    node.replaceChildren();
    const output = result.output || result.data;
    if (!output) return;
    if (output.mode === "abstract") {
      const abstract = output.abstract || {};
      node.appendChild(el("h2", "", abstract.title || ""));
      if (abstract.body) node.appendChild(el("p", "", abstract.body));
      (abstract.actions || []).forEach((action) => {
        const button = el("button", "", action.label);
        button.addEventListener("click", () =>
          call(action.module || "", action.function, action.args || {}).then((r) => render(node, r, action.module || "", action.function))
        );
        node.appendChild(button);
      });
    } else if (output.mode === "output-dependent") {
      const outputs = output.outputs || {};
      const chosen = outputs[global.musns?.frontend] || outputs.site || outputs[Object.keys(outputs)[0]];
      if (chosen) render(node, { output: chosen, data: result.data });
    } else if (output.reply || output.options) {
      node.appendChild(el("p", "", output.reply || ""));
      (output.options || []).forEach((option) => {
        const button = el("button", "", option.label);
        button.addEventListener("click", async () => {
          try {
            const result = await call(module, functionName, { text: option.value, state: output.state || {} });
            render(node, result, module, functionName);
          } catch (error) {
            node.appendChild(el("p", "error", error.message));
          }
        });
        node.appendChild(button);
      });
    } else {
      node.appendChild(el("pre", "", JSON.stringify(output, null, 2)));
    }
  }

  async function form(node, module, functionName) {
    const data = await modules();
    const list = data.modules || data;
    const mod = (Array.isArray(list) ? list : []).find((m) => m.name === module);
    if (!mod) throw new Error(`module not found: ${module}`);
    const fn = (mod.functions || []).find((f) => f.name === functionName);
    if (!fn) throw new Error(`function not found: ${functionName}`);
    node.replaceChildren();
    const values = {};
    (fn.params || []).forEach((param) => {
      const label = el("label", "", param.label || param.name);
      const input = el("input");
      input.name = param.name;
      if (param.type === "int" || param.type === "float") input.type = "number";
      if (param.type === "bool") input.type = "checkbox";
      if (param.options) {
        const select = el("select");
        param.options.forEach((option) => select.appendChild(el("option", "", option)));
        input.replaceWith(select);
        input = select;
      }
      if (param.required) input.required = true;
      label.appendChild(input);
      node.appendChild(label);
    });
    const submit = el("button", "", "Run");
    submit.addEventListener("click", async () => {
      try {
        const args = {};
        (fn.params || []).forEach((param) => {
          const value = node.querySelector(`[name="${param.name}"]`);
          if (!value) return;
          args[param.name] = value.type === "checkbox" ? value.checked : value.value;
        });
        const result = await call(module, functionName, args);
        render(node, result, module, functionName);
      } catch (error) {
        node.appendChild(el("p", "error", error.message));
      }
    });
    node.appendChild(submit);
  }

  global.musns = { requireLogin, me, feed, modules, call, render, form };
  global.musns.frontend = global.musns.frontend || "site";
})(window);