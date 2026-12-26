// Standalone account-creation page. Accounts are open to everyone; the first
// account is the bootstrap admin, later accounts are standard users.
(function () {
  "use strict";

  const form = document.getElementById("register-form");
  const status = document.getElementById("register-status");
  const submit = document.getElementById("register-submit");
  const bootstrapNote = document.getElementById("bootstrap-note");

  function setStatus(message, tone) {
    Musns.setStatus(status, message, tone || "");
  }

  async function refreshMode() {
    try {
      const bootstrap = await Musns.api("/bootstrap");
      bootstrapNote.hidden = false;
      if (bootstrap.first_run) {
        bootstrapNote.textContent =
          "This server has no accounts yet. This form creates the first account and grants it admin.";
        setStatus("This will be the first account.", "ok");
      } else {
        bootstrapNote.hidden = true;
        bootstrapNote.textContent = "";
        setStatus("", "");
      }
      submit.disabled = false;
    } catch (error) {
      bootstrapNote.hidden = false;
      bootstrapNote.textContent = "Could not load account status.";
      setStatus(`Could not load account status: ${error.message}`, "error");
      submit.disabled = true;
    }
  }

  form.addEventListener("submit", async (event) => {
    event.preventDefault();

    const username = document.getElementById("username").value.trim();
    const password = document.getElementById("password").value;
    const confirm = document.getElementById("password-confirm").value;

    if (!/^[A-Za-z0-9_-]{3,64}$/.test(username)) {
      setStatus("Username must be 3–64 characters using letters, numbers, '_' or '-'.", "error");
      return;
    }
    if (password.length < 6) {
      setStatus("Password must be at least 6 characters.", "error");
      return;
    }
    if (password !== confirm) {
      setStatus("Passwords do not match.", "error");
      return;
    }

    Musns.setBusy(submit, true, "Creating account...");
    setStatus("Creating account...", "");
    try {
      await Musns.api("/register", {
        method: "POST",
        body: JSON.stringify({ username, password }),
      });
      window.location.replace("/");
    } catch (error) {
      Musns.setBusy(submit, false, "Create account");
      setStatus(error.message, "error");
    }
  });

  refreshMode();
})();