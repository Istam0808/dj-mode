"use strict";
// The guests' page. Everything that comes from the server is put on it as
// text only: names, songs and replies are other people's words.
(() => {
  const $ = (id) => document.getElementById(id);
  const OFFLINE = "Нет связи с диджеем. Проверьте Wi-Fi";
  const STATES = { sent: "Отправлено", queued: "В плейлисте", seen: "Просмотрено" };
  const EVERY = 10000;
  let token = "";
  let picked = null;
  let wait = EVERY;
  let timer = 0;
  let typing = 0;
  let asked = 0;

  // A private window may keep nothing: then only as long as the page is open.
  const keep = {
    get: (k) => {
      try {
        return localStorage.getItem(k) || "";
      } catch {
        return "";
      }
    },
    set: (k, v) => {
      try {
        localStorage.setItem(k, v);
      } catch {
        /* as it is */
      }
    },
  };

  function el(tag, text, cls) {
    const e = document.createElement(tag);
    if (text) e.textContent = text;
    if (cls) e.className = cls;
    return e;
  }

  async function call(what, body) {
    const ctl = new AbortController();
    const late = setTimeout(() => ctl.abort(), 8000);
    try {
      const r = await fetch(`/api/${what}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal: ctl.signal,
      });
      const data = await r.json();
      if (r.ok) return data;
      throw Object.assign(new Error(data.error), { status: r.status });
    } catch (e) {
      throw e.status ? e : new Error(OFFLINE);
    } finally {
      clearTimeout(late);
    }
  }

  function banner(text) {
    // (Said once: a screen reader reads it again whenever it changes.)
    if ($("banner").textContent !== text) $("banner").textContent = text;
    $("banner").hidden = !text;
  }

  function note(text, cls) {
    $("note").textContent = text;
    $("note").className = cls || "";
  }

  function showItems(items) {
    $("mine").hidden = items.length === 0;
    $("items").replaceChildren(
      ...items.map((i) => {
        const li = el("li", "", i.state === "queued" ? "queued" : "");
        const at = new Date(i.at * 1000).toLocaleTimeString("ru", { hour: "2-digit", minute: "2-digit" });
        li.append(el("div", i.song || "Сообщение диджею", "song"), el("div", `${at} · ${STATES[i.state] || ""}`, "state"));
        if (i.reply) li.append(el("p", i.reply, "reply"));
        return li;
      }),
    );
  }

  async function refresh() {
    const s = await call("state", token ? { token } : {});
    if (s.token !== token) keep.set("guest", (token = s.token));
    $("title").textContent = document.title = s.title || "Заявка диджею";
    if (!s.search) hideFound();
    $("song").dataset.search = s.search ? "1" : "";
    showItems(s.items);
    banner("");
    $("form").hidden = false;
  }

  // While the page is looked at; less and less often when nobody answers.
  async function poll() {
    clearTimeout(timer);
    if (document.visibilityState !== "visible") return;
    try {
      await refresh();
      wait = EVERY;
    } catch (e) {
      if (e.status !== 429) banner(e.message);
      if (e.status === 403) $("form").hidden = $("mine").hidden = true;
      wait = Math.min(wait * 2, 60000);
    }
    clearTimeout(timer);
    timer = setTimeout(poll, wait);
  }

  function hideFound() {
    clearTimeout(typing);
    asked++;
    $("found").hidden = true;
    $("found").replaceChildren();
  }

  function pick(song) {
    $("song").value = [song.artist, song.title].filter(Boolean).join(" — ").slice(0, 120);
    picked = song.id;
    hideFound();
  }

  async function find(q) {
    const mine = ++asked;
    const ask = () => call("find", { token, q });
    // Refused as too soon after the one before (a network may hold that one
    // up on the way): once more a little later, unless typed on meanwhile.
    const again = (e) => e.status === 429 && new Promise((r) => setTimeout(r, 600)).then(() => mine === asked && ask());
    const songs = (await ask().catch(again).catch(() => null))?.songs;
    if (!songs) return;
    // Typed on meanwhile: another answer is on its way.
    if (mine !== asked) return;
    const rows = songs.map((s) => {
      const b = el("button");
      b.type = "button";
      b.append(el("b", s.title), el("span", s.artist));
      b.addEventListener("click", () => pick(s));
      const li = el("li");
      li.append(b);
      return li;
    });
    $("found").replaceChildren(...(rows.length ? rows : [el("li", "Такой песни у диджея не нашлось — можно попросить и так", "none")]));
    $("found").hidden = false;
  }

  $("song").addEventListener("input", () => {
    picked = null;
    hideFound();
    const q = $("song").value.trim();
    if ($("song").dataset.search && q.length >= 2) typing = setTimeout(find, 400, q);
  });

  // The key on the keyboard says «Готово»: it puts the keyboard away, and only
  // the button sends. Half a request would cost the guest one of a few.
  for (const field of [$("song"), $("name")]) {
    field.addEventListener("keydown", (e) => {
      if (e.key !== "Enter" || e.isComposing) return;
      e.preventDefault();
      field.blur();
    });
  }

  $("form").addEventListener("submit", async (e) => {
    e.preventDefault();
    if ($("send").disabled) return;
    hideFound();
    const draft = { name: $("name").value, song: $("song").value, message: $("message").value };
    if (picked) draft.songId = picked;
    $("send").disabled = true;
    note("Отправляю…");
    try {
      try {
        await call("send", { token, ...draft });
      } catch (err) {
        if (err.status !== 403) throw err;
        // The app was started again and does not know this phone: once more
        // with a new token.
        await refresh();
        await call("send", { token, ...draft });
      }
      keep.set("name", draft.name.trim());
      $("song").value = $("message").value = "";
      picked = null;
      note("Заявка отправлена", "good");
      void poll();
    } catch (err) {
      note(err.message, "bad");
    } finally {
      $("send").disabled = false;
    }
  });

  document.addEventListener("visibilitychange", () => void poll());
  token = keep.get("guest");
  $("name").value = keep.get("name");
  void poll();
})();
