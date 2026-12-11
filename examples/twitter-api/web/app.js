// X-style mock frontend for examples/twitter-api. Every call goes through the
// same-origin `/api` proxy (server.mjs) to the agent backend. Each request is
// an agent run, so expect seconds, not milliseconds — the UI shows progress
// and logs every call in the "API calls" panel.

const API = "/api";
const MAX_TWEET = 280;

const store = {
  get token() { return localStorage.getItem("x.token"); },
  set token(v) { v ? localStorage.setItem("x.token", v) : localStorage.removeItem("x.token"); },
  get me() { return JSON.parse(localStorage.getItem("x.me") ?? "null"); },
  set me(v) { v ? localStorage.setItem("x.me", JSON.stringify(v)) : localStorage.removeItem("x.me"); },
  // No "am I following X?" endpoint: remember what follow/unfollow returned.
  following(username) {
    const map = JSON.parse(localStorage.getItem("x.following") ?? "{}");
    return map[username.toLowerCase()];
  },
  setFollowing(username, value) {
    const map = JSON.parse(localStorage.getItem("x.following") ?? "{}");
    map[username.toLowerCase()] = value;
    localStorage.setItem("x.following", JSON.stringify(map));
  },
};

const displayNames = new Map();

// ---------------------------------------------------------------------------
// DOM helpers (textContent only — user content never becomes markup)
// ---------------------------------------------------------------------------

function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (v == null || v === false) continue;
    if (k === "class") el.className = v;
    else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "dataset") Object.assign(el.dataset, v);
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const child of children.flat()) {
    if (child == null || child === false) continue;
    el.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return el;
}

function spinner(label = "Agent is working…") {
  return h("div", { class: "loading" }, h("span", { class: "spin" }), label);
}

function toast(message) {
  const el = document.getElementById("toast");
  el.textContent = message;
  el.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => { el.hidden = true; }, 4000);
}

function avatar(username, size = "") {
  let hash = 0;
  for (const c of username) hash = (hash * 31 + c.charCodeAt(0)) >>> 0;
  return h("div", { class: `avatar ${size}`, style: `--hue:${hash % 360}` },
    (displayNames.get(username.toLowerCase()) ?? username).charAt(0).toUpperCase());
}

function relativeTime(iso) {
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return "";
  const s = Math.max(0, (Date.now() - t.getTime()) / 1000);
  if (s < 60) return `${Math.floor(s)}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return t.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

// ---------------------------------------------------------------------------
// API client
// ---------------------------------------------------------------------------

const ERRORS = {
  unauthorized: "Your session expired. Sign in again.",
  invalid_credentials: "Wrong username or password.",
  username_taken: "That username is taken.",
  forbidden: "You can only change your own tweets.",
  not_found: "Not found.",
  cannot_follow_self: "You can't follow yourself.",
  version_conflict: "This changed somewhere else. Reload and try again.",
  database_unavailable: "The database is unavailable. Try again shortly.",
  adapter_unreachable: "The backend isn't running (proxy couldn't reach it).",
};

function errorMessage(data, status) {
  if (data?.error === "validation_failed") return `Invalid ${data.field ?? "input"}.`;
  return ERRORS[data?.error] ?? `Request failed (${status}${data?.error ? `: ${data.error}` : ""}).`;
}

async function api(method, path, { body, auth = true, idempotent = false } = {}) {
  const headers = { accept: "application/json" };
  if (body !== undefined) headers["content-type"] = "application/json";
  if (auth && store.token) headers.authorization = `Bearer ${store.token}`;
  if (idempotent) headers["idempotency-key"] = crypto.randomUUID();

  const entry = logStart(method, path);
  const started = performance.now();
  let status = 0;
  let data = null;
  try {
    const res = await fetch(API + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    status = res.status;
    const text = await res.text();
    try { data = text ? JSON.parse(text) : null; } catch { data = { error: text.slice(0, 200) }; }
  } catch (err) {
    data = { error: "adapter_unreachable", detail: String(err) };
  }
  logEnd(entry, status, performance.now() - started, data);

  if (status === 401 && auth && store.token && path !== "/auth/signin") {
    signOut();
    toast(ERRORS.unauthorized);
  }
  return { ok: status >= 200 && status < 300, status, data };
}

// ---------------------------------------------------------------------------
// API call log panel
// ---------------------------------------------------------------------------

function logStart(method, path) {
  const li = h("li", { class: "pending" },
    h("span", { class: "method" }, method),
    h("span", { class: "path" }, path),
    h("span", { class: "status" }, "…"),
    h("span", { class: "ms" }, ""));
  document.getElementById("api-log-list").prepend(li);
  return li;
}

function logEnd(li, status, ms, data) {
  li.classList.remove("pending");
  li.classList.add(status >= 200 && status < 300 ? "ok" : "err");
  li.querySelector(".status").textContent = status || "ERR";
  li.querySelector(".ms").textContent = `${(ms / 1000).toFixed(1)}s`;
  li.title = JSON.stringify(data, null, 2)?.slice(0, 2000) ?? "";
}

document.getElementById("api-log-toggle").addEventListener("click", (e) => {
  const panel = document.getElementById("api-log");
  panel.classList.toggle("collapsed");
  e.target.textContent = panel.classList.contains("collapsed") ? "show" : "hide";
});

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

function remember(session) {
  store.token = session.token;
  store.me = session.user;
  displayNames.set(session.user.username.toLowerCase(), session.user.display_name);
}

function signOut() {
  store.token = null;
  store.me = null;
  location.hash = "#/";
  render();
}

// ---------------------------------------------------------------------------
// Auth screen
// ---------------------------------------------------------------------------

function authScreen() {
  let mode = "signin";
  const error = h("p", { class: "form-error", role: "alert" });
  const displayField = h("label", { hidden: true }, "Display name",
    h("input", { name: "display_name", maxlength: 50, autocomplete: "nickname" }));
  const submit = h("button", { class: "btn primary wide", type: "submit" }, "Sign in");
  const switchLink = h("button", { class: "link", type: "button" }, "Create an account");

  const form = h("form", { class: "auth-form" },
    h("label", {}, "Username",
      h("input", { name: "username", required: true, pattern: "[A-Za-z0-9_]{3,15}",
        title: "3–15 letters, digits or _", autocomplete: "username" })),
    h("label", {}, "Password",
      h("input", { name: "password", type: "password", required: true, minlength: 8, maxlength: 72,
        autocomplete: "current-password" })),
    displayField,
    error,
    submit,
    h("p", { class: "muted center" }, switchLink));

  switchLink.addEventListener("click", () => {
    mode = mode === "signin" ? "signup" : "signin";
    displayField.hidden = mode === "signin";
    submit.textContent = mode === "signin" ? "Sign in" : "Create account";
    switchLink.textContent = mode === "signin" ? "Create an account" : "I already have an account";
    error.textContent = "";
  });

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const f = new FormData(form);
    const body = { username: f.get("username"), password: f.get("password") };
    if (mode === "signup" && f.get("display_name").trim()) body.display_name = f.get("display_name").trim();
    submit.disabled = true;
    submit.replaceChildren(h("span", { class: "spin" }), mode === "signin" ? "Signing in…" : "Creating…");
    const res = await api("POST", mode === "signin" ? "/auth/signin" : "/auth/signup",
      { body, auth: false, idempotent: mode === "signup" });
    submit.disabled = false;
    submit.textContent = mode === "signin" ? "Sign in" : "Create account";
    if (!res.ok) {
      error.textContent = errorMessage(res.data, res.status);
      return;
    }
    remember(res.data);
    location.hash = "#/";
    render();
  });

  return h("main", { class: "auth" },
    h("div", { class: "auth-brand" }, h("div", { class: "logo-xl" }, "𝕏")),
    h("div", { class: "auth-panel" },
      h("h1", {}, "Happening now"),
      h("p", { class: "muted" },
        "A demo of an agent-run backend: every request below is handled by an LLM running SQL on Neon."),
      form));
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

function layout(main) {
  const me = store.me;
  const nav = h("nav", { class: "left" },
    h("a", { class: "logo", href: "#/" }, "𝕏"),
    h("a", { class: "nav-item", href: "#/" }, "⌂", h("span", {}, "Home")),
    h("a", { class: "nav-item", href: `#/u/${me.username}` }, "◯", h("span", {}, "Profile")),
    h("button", { class: "btn primary nav-post", onclick: () => {
      location.hash = "#/";
      setTimeout(() => document.querySelector(".composer textarea")?.focus(), 50);
    } }, "Post"),
    h("div", { class: "nav-me" },
      avatar(me.username),
      h("div", { class: "who" },
        h("strong", {}, me.display_name),
        h("span", { class: "muted" }, `@${me.username}`)),
      h("button", { class: "link", onclick: signOut, title: "Sign out (forgets the token locally)" }, "Sign out")));

  const search = h("form", { class: "search" },
    h("input", { name: "q", placeholder: "Go to @username", autocomplete: "off" }));
  search.addEventListener("submit", (e) => {
    e.preventDefault();
    const q = new FormData(search).get("q").trim().replace(/^@/, "");
    if (q) location.hash = `#/u/${encodeURIComponent(q)}`;
  });

  const right = h("aside", { class: "right" },
    search,
    h("section", { class: "card" },
      h("h2", {}, "About this demo"),
      h("p", { class: "muted" },
        "There is no hand-written API code. Each call is an agent run that follows LOGIC.md and " +
        "writes one SQL statement through Neon's MCP server. Watch the API calls panel for latency."),
      h("p", { class: "muted" }, "Tip: visit eval_alice or eval_bob if you seeded the eval users.")));

  return h("div", { class: "shell" }, nav, h("main", { class: "center" }, main), right);
}

// ---------------------------------------------------------------------------
// Tweets
// ---------------------------------------------------------------------------

function tweetCard(tweet, { onDeleted } = {}) {
  const me = store.me;
  const mine = me && tweet.author_id === me.id;
  const name = displayNames.get(tweet.author_username.toLowerCase()) ?? tweet.author_username;
  const body = h("p", { class: "tweet-body" }, tweet.body);
  const meta = h("span", { class: "muted" },
    ` · ${relativeTime(tweet.created_at)}`, tweet.edited_at ? " · edited" : "");

  const card = h("article", { class: "tweet" },
    h("a", { href: `#/u/${tweet.author_username}` }, avatar(tweet.author_username)),
    h("div", { class: "tweet-main" },
      h("header", {},
        h("a", { class: "name", href: `#/u/${tweet.author_username}` }, name),
        h("span", { class: "muted" }, ` @${tweet.author_username}`),
        meta),
      body,
      mine ? h("div", { class: "tweet-actions" },
        h("button", { class: "link", onclick: () => startEdit() }, "Edit"),
        h("button", { class: "link danger", onclick: () => remove() }, "Delete")) : null));

  function startEdit() {
    const area = h("textarea", { maxlength: MAX_TWEET, rows: 3 });
    area.value = tweet.body;
    const save = h("button", { class: "btn primary small" }, "Save");
    const cancel = h("button", { class: "btn small" }, "Cancel");
    const editor = h("div", { class: "edit" }, area, h("div", { class: "row" }, cancel, save));
    body.replaceWith(editor);
    area.focus();
    cancel.addEventListener("click", () => editor.replaceWith(body));
    save.addEventListener("click", async () => {
      const text = area.value;
      if (!text.trim() || text.length > MAX_TWEET) return toast("A tweet is 1–280 characters.");
      save.disabled = true;
      save.replaceChildren(h("span", { class: "spin" }), "Saving…");
      const res = await api("PATCH", `/tweets/${tweet.id}`,
        { body: { body: text, version: tweet.version } });
      if (!res.ok) {
        save.disabled = false;
        save.textContent = "Save";
        return toast(errorMessage(res.data, res.status));
      }
      Object.assign(tweet, res.data);
      card.replaceWith(tweetCard(tweet, { onDeleted }));
    });
  }

  async function remove() {
    if (!confirm("Delete this post?")) return;
    card.classList.add("busy");
    const res = await api("DELETE", `/tweets/${tweet.id}`);
    if (!res.ok) {
      card.classList.remove("busy");
      return toast(errorMessage(res.data, res.status));
    }
    card.remove();
    onDeleted?.(tweet);
    toast("Post deleted.");
  }

  return card;
}

function composer(onPosted) {
  const area = h("textarea", { placeholder: "What is happening?!", rows: 3, maxlength: 400 });
  const count = h("span", { class: "count" }, String(MAX_TWEET));
  const post = h("button", { class: "btn primary", disabled: true }, "Post");

  area.addEventListener("input", () => {
    const left = MAX_TWEET - area.value.length;
    count.textContent = String(left);
    count.classList.toggle("over", left < 0);
    post.disabled = !area.value.trim() || left < 0;
  });

  post.addEventListener("click", async () => {
    post.disabled = true;
    post.replaceChildren(h("span", { class: "spin" }), "Posting…");
    const res = await api("POST", "/tweets", { body: { body: area.value }, idempotent: true });
    post.textContent = "Post";
    if (!res.ok) {
      post.disabled = false;
      return toast(errorMessage(res.data, res.status));
    }
    area.value = "";
    count.textContent = String(MAX_TWEET);
    onPosted(res.data);
  });

  return h("div", { class: "composer" },
    avatar(store.me.username),
    h("div", { class: "composer-main" }, area, h("div", { class: "row" }, count, post)));
}

function tweetList(tweets, emptyText) {
  const list = h("div", { class: "tweets" });
  const empty = h("p", { class: "empty muted" }, emptyText);
  const refreshEmpty = () => { empty.hidden = list.querySelector(".tweet") != null; };
  for (const t of tweets) list.append(tweetCard(t, { onDeleted: refreshEmpty }));
  list.append(empty);
  refreshEmpty();
  return {
    el: list,
    prepend(t) { list.prepend(tweetCard(t, { onDeleted: refreshEmpty })); refreshEmpty(); },
  };
}

// ---------------------------------------------------------------------------
// Pages
// ---------------------------------------------------------------------------

async function homePage(container) {
  const feed = h("div", {}, spinner("Loading your timeline…"));
  let list = null;
  container.replaceChildren(
    h("header", { class: "page-head" }, h("h1", {}, "Home")),
    composer((t) => list ? list.prepend(t) : null),
    feed);

  const res = await api("GET", "/timeline?limit=50");
  if (!res.ok) {
    feed.replaceChildren(h("p", { class: "empty muted" }, errorMessage(res.data, res.status)));
    return;
  }
  list = tweetList(res.data.tweets ?? [], "Your timeline is empty. Post something, or follow someone.");
  feed.replaceChildren(list.el);
}

async function profilePage(container, username) {
  container.replaceChildren(
    h("header", { class: "page-head" },
      h("a", { class: "back", href: "#/" }, "←"),
      h("h1", {}, `@${username}`)),
    spinner("Loading profile…"));

  const [profileRes, tweetsRes] = await Promise.all([
    api("GET", `/users/${encodeURIComponent(username)}`, { auth: false }),
    api("GET", `/users/${encodeURIComponent(username)}/tweets?limit=50`, { auth: false }),
  ]);
  if (!profileRes.ok) {
    container.lastChild.replaceWith(
      h("p", { class: "empty muted" }, profileRes.status === 404
        ? "This account doesn't exist." : errorMessage(profileRes.data, profileRes.status)));
    return;
  }

  const p = profileRes.data;
  displayNames.set(p.username.toLowerCase(), p.display_name);
  const isMe = store.me && p.id === store.me.id;
  const followers = h("strong", {}, String(p.followers_count));

  let action;
  if (isMe) {
    action = h("button", { class: "btn outline", onclick: () => editProfile(p, () => profilePage(container, username)) },
      "Edit profile");
  } else {
    let following = store.following(p.username) === true;
    action = h("button", { class: "btn" });
    const paint = () => {
      action.className = following ? "btn outline following" : "btn primary-dark";
      action.textContent = following ? "Following" : "Follow";
      action.dataset.hover = following ? "Unfollow" : "Follow";
    };
    paint();
    action.addEventListener("click", async () => {
      action.disabled = true;
      action.replaceChildren(h("span", { class: "spin" }));
      const res = await api(following ? "DELETE" : "POST", `/users/${encodeURIComponent(p.username)}/follow`);
      action.disabled = false;
      if (!res.ok) {
        paint();
        return toast(errorMessage(res.data, res.status));
      }
      const delta = res.data.following === following ? 0 : res.data.following ? 1 : -1;
      following = res.data.following;
      store.setFollowing(p.username, following);
      followers.textContent = String(Number(followers.textContent) + delta);
      paint();
    });
  }

  const website = /^https?:\/\//.test(p.website ?? "")
    ? h("a", { href: p.website, target: "_blank", rel: "noopener noreferrer" }, p.website.replace(/^https?:\/\//, ""))
    : null;
  const joined = new Date(p.created_at);

  const header = h("section", { class: "profile" },
    h("div", { class: "banner" }),
    h("div", { class: "profile-top" }, avatar(p.username, "xl"), action),
    h("h2", {}, p.display_name),
    h("p", { class: "muted" }, `@${p.username}`),
    p.bio ? h("p", { class: "bio" }, p.bio) : null,
    h("p", { class: "muted facts" },
      p.location ? h("span", {}, `⌖ ${p.location}`) : null,
      website ? h("span", {}, "🔗 ", website) : null,
      Number.isNaN(joined.getTime()) ? null
        : h("span", {}, `Joined ${joined.toLocaleDateString(undefined, { month: "long", year: "numeric" })}`)),
    h("p", { class: "counts" },
      h("span", {}, h("strong", {}, String(p.following_count)), " Following"),
      h("span", {}, followers, " Followers"),
      h("span", {}, h("strong", {}, String(p.tweets_count)), " Posts")));

  const tweets = tweetsRes.ok ? tweetsRes.data.tweets ?? [] : [];
  container.lastChild.replaceWith(header);
  container.append(tweetList(tweets, isMe ? "You haven't posted yet." : "No posts yet.").el);
}

function editProfile(p, onSaved) {
  const fields = [
    ["display_name", "Name", 50],
    ["bio", "Bio", 160],
    ["location", "Location", 30],
    ["website", "Website", 100],
  ];
  const inputs = Object.fromEntries(fields.map(([k, , max]) => {
    const el = k === "bio" ? h("textarea", { name: k, maxlength: max, rows: 3 }) : h("input", { name: k, maxlength: max });
    el.value = p[k] ?? "";
    return [k, el];
  }));
  const error = h("p", { class: "form-error", role: "alert" });
  const save = h("button", { class: "btn primary-dark", type: "submit" }, "Save");
  const close = () => dialog.remove();

  const form = h("form", { class: "modal" },
    h("header", {},
      h("button", { class: "link", type: "button", onclick: close }, "✕"),
      h("h2", {}, "Edit profile"),
      save),
    fields.map(([k, label]) => h("label", {}, label, inputs[k])),
    error);
  const dialog = h("div", { class: "backdrop", onclick: (e) => { if (e.target === dialog) close(); } }, form);

  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const changes = {};
    for (const [k] of fields) {
      const v = k === "display_name" ? inputs[k].value.trim() : inputs[k].value;
      if (v !== (p[k] ?? "")) changes[k] = v;
    }
    if (!Object.keys(changes).length) return close();
    save.disabled = true;
    save.replaceChildren(h("span", { class: "spin" }), "Saving…");
    const res = await api("PATCH", "/me", { body: { ...changes, version: p.version } });
    save.disabled = false;
    save.textContent = "Save";
    if (!res.ok) {
      error.textContent = errorMessage(res.data, res.status);
      return;
    }
    store.me = { ...store.me, ...res.data };
    displayNames.set(res.data.username.toLowerCase(), res.data.display_name);
    close();
    toast("Profile saved.");
    onSaved();
  });

  document.body.append(dialog);
  inputs.display_name.focus();
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

function render() {
  const app = document.getElementById("app");
  if (!store.token || !store.me) {
    app.replaceChildren(authScreen());
    return;
  }
  displayNames.set(store.me.username.toLowerCase(), store.me.display_name);
  const center = h("div");
  app.replaceChildren(layout(center));

  const profile = location.hash.match(/^#\/u\/([^/]+)$/);
  if (profile) profilePage(center, decodeURIComponent(profile[1]));
  else homePage(center);
}

window.addEventListener("hashchange", render);
render();
