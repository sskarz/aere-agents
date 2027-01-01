// Changed for Aere Agents.
// Signs this browser in, then loads the app (ADR-0016).
//
// The pairing link carries the token in the URL fragment, which browsers
// never send to a server. It is read here, removed from the address bar,
// and traded once (in a POST body) for an HttpOnly session cookie that
// scripts, this one included, cannot read. Browsers send that cookie to
// every port of this host, so it comes with a page key, kept in this page's
// own storage: nothing opens without both. A file, not an inline script,
// so the page works under a strict Content-Security-Policy.

const boot = document.getElementById("boot");
const pairScreen = document.getElementById("pair");
const input = document.getElementById("pair-input");
const button = document.getElementById("pair-button");
const error = document.getElementById("pair-error");

/** The pairing token in the fragment, if any; the fragment is cleared
 *  either way. */
function takeTokenFromAddress() {
  const token = /(?:^#|&)token=([^&]+)/.exec(location.hash);
  if (location.hash) history.replaceState(null, "", location.pathname + location.search);
  return token ? decodeURIComponent(token[1]) : null;
}

/** A pasted pairing link, or a bare token. */
function tokenFromText(text) {
  const match = /token=([A-Za-z0-9_-]+)/.exec(text);
  return (match ? match[1] : text).trim();
}

/** Where the page key is kept; the app reads it there too
 *  (`loft-client/src/web.rs`). */
const PAGE_KEY = "aere-agents-page-key";

function pageKey() {
  return { "X-Aere-Agents-Key": localStorage.getItem(PAGE_KEY) ?? "" };
}

/** Whether this browser is signed in. */
async function signedIn() {
  return (await fetch("api/session", { cache: "no-store", headers: pageKey() })).ok;
}

async function pair(token) {
  const reply = await fetch("api/pair", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ token }),
  });
  if (reply.ok) {
    localStorage.setItem(PAGE_KEY, (await reply.json()).key);
    return null;
  }
  if (reply.status === 429) {
    const wait = Number(reply.headers.get("Retry-After")) || 60;
    return `Too many tries. Wait ${wait} seconds, then try again.`;
  }
  if (reply.status === 401) {
    return "That link isn't valid any more. Copy a new one from Settings ▸ Web access.";
  }
  return "Couldn't pair. Check that Aere Agents is running, then try again.";
}

function askToPair(message) {
  boot.hidden = true;
  pairScreen.hidden = false;
  error.textContent = message ?? "";
  input.focus();
}

async function submit() {
  const token = tokenFromText(input.value);
  if (!token) return;
  button.disabled = true;
  error.textContent = "";
  let problem;
  try {
    problem = await pair(token);
  } catch {
    problem = "Couldn't reach Aere Agents. Check that it's running, then try again.";
  }
  button.disabled = false;
  if (problem) {
    error.textContent = problem;
    return;
  }
  input.value = "";
  pairScreen.hidden = true;
  boot.hidden = false;
  await startApp();
}

/** The app's module, counting what has arrived: a first load is several
 *  megabytes, and over a slow link takes seconds. The daemon says the
 *  decoded size (`X-Aere-Agents-Size`); the stream counts decoded bytes. */
async function appModule() {
  const url = new URL("./loft_web_bg.wasm", import.meta.url);
  const reply = await fetch(url);
  const total = Number(reply.headers.get("X-Aere-Agents-Size")) || 0;
  if (!reply.ok || !reply.body || !total) return reply;
  let seen = 0;
  let shown = -1;
  const counted = reply.body.pipeThrough(
    new TransformStream({
      transform(chunk, out) {
        seen += chunk.byteLength;
        const percent = Math.min(100, Math.floor((seen / total) * 100));
        if (percent !== shown) {
          shown = percent;
          boot.textContent =
            percent < 100 ? `Loading Aere Agents… ${percent}%` : "Starting Aere Agents…";
        }
        out.enqueue(chunk);
      },
    }),
  );
  // Still a wasm response, so it compiles while it downloads.
  return new Response(counted, {
    status: reply.status,
    headers: { "Content-Type": reply.headers.get("Content-Type") ?? "application/wasm" },
  });
}

async function startApp() {
  boot.textContent = "Loading Aere Agents…";
  try {
    // The app says when it has drawn its first frame.
    addEventListener("aere-agents-ready", () => boot.remove(), { once: true });
    const { default: init } = await import("./loft_web.js");
    await init({ module_or_path: appModule() });
  } catch (err) {
    console.error(err);
    boot.textContent = "Aere Agents couldn't start in this browser.";
  }
}

// The app asks to be signed out (Settings ▸ Sign out of this browser).
addEventListener("aere-agents-sign-out", async () => {
  try {
    await fetch("api/logout", { method: "POST", headers: pageKey() });
  } finally {
    localStorage.removeItem(PAGE_KEY);
    location.reload();
  }
});

button.addEventListener("click", submit);
input.addEventListener("keydown", (event) => {
  if (event.key === "Enter") submit();
});

const token = takeTokenFromAddress();
try {
  const problem = token ? await pair(token) : null;
  if (problem) askToPair(problem);
  else if (token || (await signedIn())) await startApp();
  else askToPair();
} catch {
  boot.textContent = "Couldn't reach Aere Agents. Check that it's running, then reload.";
}
