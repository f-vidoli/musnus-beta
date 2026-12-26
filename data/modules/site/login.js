// Standalone sign-in page. It shares the session/key helpers with the rest of
// the site, then either shows the signed-in state or submits the login form.
(function () {
  "use strict";

  const form = document.getElementById("login-form");
  const status = document.getElementById("login-status");
  const signedIn = document.getElementById("signed-in");
  const signedInText = document.getElementById("signed-in-text");
  const signOut = document.getElementById("sign-out");

  async function showSignedIn() {
    const me = await Musns.identity();
    if (!me) return false;
    form.hidden = true;
    signedIn.hidden = false;
    const name = me.username || me.label || "account";
    signedInText.textContent = `You are signed in as ${name}.`;
    return true;
  }

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    const username = document.getElementById("username").value.trim();
    const password = document.getElementById("password").value;
    if (!username || !password) {
      Musns.setStatus(status, "Enter your username and password.", "error");
      return;
    }

    Musns.setBusy(document.getElementById("login-submit"), true, "Logging in...");
    Musns.setStatus(status, "Logging in...", "");
    try {
      await Musns.login(username, password);
      const next = new URLSearchParams(location.search).get("next") || "/";
      window.location.replace(next.startsWith("/") ? next : "/");
    } catch (error) {
      Musns.setBusy(document.getElementById("login-submit"), false, "Log in");
      Musns.setStatus(status, error.message, "error");
    }
  });

  signOut.addEventListener("click", async () => {
    await Musns.logout();
    window.location.replace("/login");
  });

  showSignedIn().then((signed) => {
    if (signed) {
      const next = new URLSearchParams(location.search).get("next") || "/";
      window.location.replace(next.startsWith("/") ? next : "/");
    } else {
      signedIn.hidden = true;
      form.hidden = false;
    }
  });
})();