// Global chat and Friends — Python `_init_chat_view` / `_init_friends_view`.
// The backend signs every write with the logged-in nickname.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const chat = {};
  const fr = { tab: "cloud", data: null };
  const signedOut = (page) => {
    const card = ui.el("section", { class: "settings-section signin-card", hidden: true },
      ui.el("h2", { text: "Потрібен вхід в акаунт" }),
      ui.el("p", { class: "muted", text: "Спільнота Lunarix доступна після входу. Твій нікнейм береться з акаунта." }),
      ui.button("Перейти до акаунта", () => api.tab("account")));
    page.querySelector(".page-heading").after(card);
    return card;
  };
  // ── Chat ──
  function mountChat() {
    const page = ui.page("chat", "Онлайн спілкування між усіма користувачами Lunarix Client", "Глобальний чат",
      ui.button("↻ Оновити", () => loadChat(true), "button quiet compact"));
    chat.signin = signedOut(page);
    chat.list = ui.el("div", { class: "chat-list", role: "log", "aria-live": "polite", tabindex: "0" });
    chat.input = ui.el("input", { maxlength: 300, placeholder: "Напишіть повідомлення в глобальний чат… (Enter для надсилання)", autocomplete: "off" });
    chat.send = ui.button("Надіслати ➤", send, "button primary");
    chat.input.addEventListener("keydown", (event) => { if (event.key === "Enter") { event.preventDefault(); send(); } });
    chat.body = ui.el("div", { class: "chat-body" }, chat.list, ui.el("div", { class: "chat-bar" }, chat.input, chat.send));
    page.append(chat.body);
  }
  async function loadChat(force) {
    if (!api.state.account) return;
    if (!force && chat.loaded) return;
    if (!chat.list.children.length) chat.list.append(ui.empty("Завантаження чату…"));
    try {
      const view = await api.invoke("chat_messages");
      chat.loaded = true;
      const atBottom = chat.list.scrollHeight - chat.list.scrollTop - chat.list.clientHeight < 60;
      ui.clear(chat.list);
      const messages = Array.isArray(view?.messages) ? view.messages : [];
      if (!messages.length) chat.list.append(ui.empty("Повідомлень поки що немає. Будьте першим!"));
      for (const m of messages) {
        const mine = String(m.author || "").toLowerCase() === String(view.me || "").toLowerCase();
        chat.list.append(ui.el("article", { class: `chat-message${mine ? " mine" : ""}` }, ui.head(api, m.author, 28),
          ui.el("div", { class: "grow" },
            ui.el("div", { class: "chat-meta" }, ui.el("strong", { text: `${m.author || "Player"}${mine ? " (Ви)" : ""}` }), ui.el("span", { class: "muted small", text: String(m.created_at || "").slice(0, 16).replace("T", " ") })),
            ui.el("p", { class: "chat-text", text: m.text || "" }))));
      }
      if (atBottom || force) chat.list.scrollTop = chat.list.scrollHeight;
    } catch (error) {
      ui.clear(chat.list).append(ui.empty("Не вдалося завантажити чат."));
      if (force) api.notify(ui.message(api, error));
    }
  }
  async function send() {
    const message = chat.input.value.trim();
    if (!message || chat.sending) return;
    chat.sending = true;
    chat.send.disabled = true;
    chat.send.textContent = "…";
    try {
      await api.invoke("chat_send", { message });
      chat.input.value = "";
      await loadChat(true);
    } catch (error) { api.notify(ui.message(api, error)); }
    finally { chat.sending = false; chat.send.disabled = false; chat.send.textContent = "Надіслати ➤"; }
  }
  // ── Friends ──
  function mountFriends() {
    const page = ui.page("friends", "Спільнота та друзі Lunarix", "Друзі", ui.button("↻ Оновити", () => loadFriends(true), "button quiet compact"));
    fr.signin = signedOut(page);
    fr.search = ui.el("input", { placeholder: "Пошук нікнейму…", autocomplete: "off", "aria-label": "Пошук нікнейму" });
    fr.direct = ui.el("input", { placeholder: "Нікнейм гравця…", maxlength: 64, autocomplete: "off", "aria-label": "Нікнейм для додавання" });
    fr.action = ui.button("+ Додати за ніком", directAdd, "button primary compact");
    fr.list = ui.el("div", { class: "item-list" });
    fr.search.addEventListener("input", renderFriends);
    fr.direct.addEventListener("keydown", (e) => { if (e.key === "Enter") directAdd(); });
    fr.segments = ui.segments([["cloud", "Друзі софту"], ["local", "Ігрові (Minecraft)"], ["requests", "Заявки"], ["users", "Усі користувачі"]], (id) => {
      fr.tab = id;
      fr.direct.placeholder = id === "local" ? "Нікнейм у Minecraft…" : "Нікнейм гравця…";
      fr.action.textContent = id === "local" ? "+ Додати в гру" : "+ Додати за ніком";
      renderFriends();
    });
    fr.body = ui.el("div", {}, fr.segments, ui.el("div", { class: "toolbar" }, fr.search, ui.el("div", { class: "toolbar-end" }, fr.direct, fr.action)), fr.list);
    page.append(fr.body);
    fr.segments.select("cloud");
  }
  async function loadFriends(force) {
    if (!api.state.account || (!force && fr.data)) { renderFriends(); return; }
    ui.clear(fr.list).append(ui.empty("Завантаження списків друзів…"));
    try { fr.data = await api.invoke("friends_data"); }
    catch (error) { fr.data = null; ui.clear(fr.list).append(ui.empty("Не вдалося завантажити друзів.")); api.notify(ui.message(api, error)); return; }
    renderFriends();
  }
  const presenceOf = (name) => fr.data?.presence?.[String(name).toLowerCase()] || { is_online: false, text: "Офлайн" };
  const dot = (p) => ui.el("span", { class: `presence${p.is_online ? " online" : ""}${p.in_game ? " in-game" : ""}`, "aria-hidden": "true" });
  const act = (fn, done) => async () => {
    try { const msg = await fn(); if (done) api.notify(typeof done === "function" ? done(msg) : done, true); await loadFriends(true); }
    catch (error) { api.notify(ui.message(api, error)); }
  };
  function personRow(name, status, ...buttons) {
    const p = presenceOf(name);
    return ui.card(ui.head(api, name, 36), ui.el("div", { class: "grow" },
      ui.el("div", { class: "name-row" }, dot(p), ui.el("strong", { text: name })),
      ui.el("p", { class: "muted small", text: status ?? `Статус: ${p.text}` })), ui.el("div", { class: "row-actions" }, ...buttons));
  }
  function renderFriends() {
    if (!fr.list) return;
    ui.clear(fr.list);
    const d = fr.data;
    if (!d) return;
    const q = fr.search.value.trim().toLowerCase();
    const match = (n) => String(n).toLowerCase().includes(q);
    const local = (d.local || []).map((n) => n.toLowerCase());
    const header = (text) => fr.list.append(ui.el("h2", { class: "list-heading", text }));
    if (fr.tab === "cloud") {
      const list = (d.friends || []).filter(match);
      header(`Друзі акаунту Lunarix — ${(d.friends || []).length}`);
      if (!list.length) fr.list.append(ui.empty(q ? "Нічого не знайдено." : "У вас ще немає друзів. Додайте їх у вкладці «Усі користувачі»."));
      for (const name of list) {
        const inGame = local.includes(name.toLowerCase());
        fr.list.append(personRow(name, `Статус: ${presenceOf(name).text}${inGame ? " · є у friends.json" : ""}`,
          inGame ? null : ui.button("+ В гру", act(() => api.invoke("local_friend_add", { name }), `Друга «${name}» додано до ігрового файлу friends.json!`)),
          ui.button("Видалити", async () => { if (await ui.confirm("Видалення з друзів", `Ви впевнені, що бажаєте видалити «${name}» з друзів софту?`, "Видалити")) act(() => api.invoke("friend_remove", { name }), "Дружбу розірвано")(); }, "button quiet compact")));
      }
    } else if (fr.tab === "local") {
      const list = (d.local || []).filter(match);
      header(`Ігрові друзі Minecraft (friends.json) — ${(d.local || []).length}`);
      fr.list.append(ui.el("p", { class: "muted small", text: `Файл: ${d.local_file || ""}` }));
      if (!list.length) fr.list.append(ui.empty("Список ігрових друзів порожній."));
      for (const name of list) {
        fr.list.append(personRow(name, undefined,
          ui.button("Видалити з гри", async () => { if (await ui.confirm("Видалення з гри", `Видалити нікнейм «${name}» з ігрового файлу friends.json?`, "Видалити")) act(() => api.invoke("local_friend_remove", { name }))(); }, "button quiet compact")));
      }
    } else if (fr.tab === "requests") {
      const incoming = (d.incoming || []).filter((r) => match(r.user));
      const outgoing = (d.outgoing || []).filter((r) => match(r.user));
      header(`Вхідні заявки у друзі (${(d.incoming || []).length})`);
      if (!incoming.length) fr.list.append(ui.empty("Немає нових вхідних заявок."));
      for (const r of incoming) fr.list.append(personRow(r.user, "Хоче додати вас у друзі Lunarix",
        ui.button("✓ Прийняти", act(() => api.invoke("friend_request_accept", { id: r.id }), `${r.user} тепер ваш друг!`), "button primary compact"),
        ui.button("✕ Відхилити", act(() => api.invoke("friend_request_delete", { id: r.id })), "button quiet compact")));
      header(`Надіслані заявки (${(d.outgoing || []).length})`);
      if (!outgoing.length) fr.list.append(ui.empty("Немає очікуючих надісланих заявок."));
      for (const r of outgoing) fr.list.append(personRow(r.user, "Заявку надіслано · Очікує підтвердження",
        ui.button("Скасувати", act(() => api.invoke("friend_request_delete", { id: r.id })), "button quiet compact")));
    } else {
      const me = String(d.me || "").toLowerCase();
      const others = (d.users || []).filter((u) => u.toLowerCase() !== me);
      const list = others.filter(match);
      header(`Усі зареєстровані користувачі Lunarix (${others.length})`);
      if (!list.length) fr.list.append(ui.empty("Користувачів не знайдено."));
      const friends = (d.friends || []).map((n) => n.toLowerCase());
      for (const name of list.slice(0, 200)) {
        const key = name.toLowerCase();
        const inc = (d.incoming || []).find((r) => r.user.toLowerCase() === key);
        const out = (d.outgoing || []).find((r) => r.user.toLowerCase() === key);
        let buttons;
        if (friends.includes(key)) buttons = [ui.el("span", { class: "badge good", text: "✓ У друзях" }), ui.button("Видалити", act(() => api.invoke("friend_remove", { name }), "Дружбу розірвано"), "button quiet compact")];
        else if (inc) buttons = [ui.button("✓ Прийняти заявку", act(() => api.invoke("friend_request_accept", { id: inc.id }), `${name} тепер ваш друг!`), "button primary compact")];
        else if (out) buttons = [ui.el("span", { class: "badge", text: "⏳ Запит надіслано" }), ui.button("Скасувати", act(() => api.invoke("friend_request_delete", { id: out.id })), "button quiet compact")];
        else buttons = [ui.button("+ Додати в друзі", act(() => api.invoke("friend_request_send", { target: name }), `Заявку надіслано гравцю ${name}!`), "button primary compact")];
        fr.list.append(personRow(name, undefined, ...buttons));
      }
    }
  }
  function directAdd() {
    const name = fr.direct.value.trim();
    if (!name) { api.notify("Введіть нікнейм гравця!"); return; }
    fr.direct.value = "";
    if (fr.tab === "local") act(async () => { if (!(await api.invoke("local_friend_add", { name }))) throw new Error(`Гравець «${name}» вже є у списку ігрових друзів!`); }, `Гравця «${name}» додано у friends.json клієнта!`)();
    else act(() => api.invoke("friend_request_send", { target: name }), (target) => `Заявку надіслано гравцю ${target || name}!`)();
  }
  (window.LunarixExtensions ||= []).push({
    tabs: [{ id: "chat", label: "Глобальний чат" }, { id: "friends", label: "Друзі" }],
    mount(context) {
      api = context;
      mountChat();
      mountFriends();
      // Python refreshed the chat on demand; poll gently only while visible.
      setInterval(() => { if (api.state.tab === "chat" && api.state.account && !document.hidden) loadChat(true).catch(() => {}); }, 15000);
    },
    async enter(id) {
      if (!api.state.bridge) return;
      if (id === "chat") await loadChat(false);
      if (id === "friends") await loadFriends(false);
    },
    render() {
      if (!api) return;
      const signed = Boolean(api.state.account);
      chat.signin.hidden = fr.signin.hidden = signed;
      chat.body.hidden = fr.body.hidden = !signed;
      if (!signed) { chat.loaded = false; fr.data = null; }
    }
  });
})();
