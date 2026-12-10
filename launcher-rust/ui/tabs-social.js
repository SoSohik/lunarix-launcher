// Global chat and Friends — Python `_init_chat_view` / `_init_friends_view`.
// Friendship writes use the session JWT and a server-verified identity binding.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const chat = {};
  const fr = { tab: "cloud", data: null, searchEpoch: 0 };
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
  // ── Friends: UID-bound RPC; game friends remain a separate local file. ──
  const socialMessages = {
    backend_pending: "Сервер друзів ще очікує безпечного підключення. Це не порожній список.",
    account_unlinked: "Зв’язок профілю ще не підтверджено власником сервера. Однаковий нікнейм не доводить власність.",
    not_authenticated: "Увійди в акаунт знову.",
    second_factor_required: "Підтвердь другий фактор входу в акаунті.",
    already_exists: "Ви вже друзі або заявка вже існує. Список оновлено.",
    stale_request: "Заявка вже змінилася або недоступна. Список оновлено.",
    self_request: "Не можна додати себе.",
    not_found: "Підтверджений профіль не знайдено.",
    invalid_query: "Введи від 2 до 64 символів нікнейму.",
    generic: "Не вдалося завантажити або зберегти друзів. Онови список.",
  };
  const socialMessage = (error) => socialMessages[String(error?.message || error).replace(/^.*social:/, "")] || socialMessages.generic;
  const same = (a, b) => String(a).toLowerCase() === String(b).toLowerCase();
  function resetFriends() {
    fr.epoch = (fr.epoch || 0) + 1;
    fr.data = null; fr.results = null; fr.localData = null; fr.error = null; fr.busy = false; fr.loading = false;
    fr.searchEpoch++;
    if (fr.search) fr.search.value = "";
    if (fr.direct) fr.direct.value = "";
  }
  function mountFriends() {
    const page = ui.page("friends", "Спільнота та друзі Lunarix", "Друзі", ui.button("↻ Оновити", () => loadFriends(true), "button quiet compact"));
    fr.signin = signedOut(page);
    fr.search = ui.el("input", { placeholder: "Пошук нікнейму…", maxlength: 64, autocomplete: "off", "aria-label": "Пошук нікнейму" });
    fr.find = ui.button("Знайти гравця", searchPlayers, "button primary compact");
    fr.direct = ui.el("input", { placeholder: "Нікнейм гравця…", maxlength: 64, autocomplete: "off", "aria-label": "Нікнейм для додавання" });
    fr.action = ui.button("+ Додати за ніком", directAdd, "button primary compact");
    fr.list = ui.el("div", { class: "item-list", "aria-live": "polite" });
    fr.search.addEventListener("input", () => { if (fr.tab === "users") { fr.searchEpoch = (fr.searchEpoch || 0) + 1; fr.results = null; } renderFriends(); });
    fr.search.addEventListener("keydown", (e) => { if (e.key === "Enter" && fr.tab === "users") { e.preventDefault(); searchPlayers(); } });
    fr.direct.addEventListener("keydown", (e) => { if (e.key === "Enter") directAdd(); });
    fr.segments = ui.segments([["cloud", "Друзі Lunarix"], ["local", "Ігрові (Minecraft)"], ["requests", "Заявки"], ["users", "Знайти гравця"]], (id) => {
      fr.tab = id;
      fr.direct.placeholder = id === "local" ? "Нікнейм у Minecraft…" : "Нікнейм спільноти…";
      fr.action.textContent = id === "local" ? "+ Додати в гру" : "+ Додати за ніком";
      renderFriends();
    });
    fr.body = ui.el("div", {}, fr.segments, ui.el("div", { class: "toolbar" }, fr.search, fr.find,
      ui.el("div", { class: "toolbar-end" }, fr.direct, fr.action)), fr.list);
    page.append(fr.body);
    fr.segments.select("cloud");
  }
  async function loadFriends(force) {
    if (!api.state.account || fr.loading || fr.busy || (!force && fr.data)) { renderFriends(); return; }
    const epoch = fr.epoch || 0;
    fr.loading = true; fr.error = null; renderFriends();
    // Local friends remain usable when the cloud RPC is pending/unlinked.
    const local = api.invoke("local_friends_data").then((d) => { if (epoch === (fr.epoch || 0)) fr.localData = d; }).catch(() => {});
    try {
      const data = await api.invoke("friends_data");
      if (epoch !== (fr.epoch || 0)) return;
      fr.data = data;
    } catch (error) {
      if (epoch !== (fr.epoch || 0)) return;
      fr.data = null; fr.results = null; fr.error = socialMessage(error);
    } finally {
      await local;
      if (epoch === (fr.epoch || 0)) { fr.loading = false; renderFriends(); }
    }
  }
  async function searchPlayers() {
    if (fr.busy || fr.loading || !fr.data?.linked) return;
    const query = fr.search.value.trim();
    if (query.length < 2 || query.length > 64) { api.notify(socialMessages.invalid_query); return; }
    const epoch = fr.epoch || 0, searchEpoch = ++fr.searchEpoch;
    fr.busy = true; fr.error = null; fr.results = null; renderFriends();
    try {
      const players = await api.invoke("friends_search", { query });
      if (epoch === (fr.epoch || 0) && searchEpoch === fr.searchEpoch) fr.results = players;
    } catch (error) {
      if (epoch === (fr.epoch || 0)) {
        fr.error = socialMessage(error);
        if (/social:(second_factor_required|not_authenticated|account_unlinked)/.test(String(error))) fr.data = null;
      }
    } finally { if (epoch === (fr.epoch || 0)) { fr.busy = false; renderFriends(); } }
  }
  const act = (fn, done) => async () => {
    if (fr.busy || fr.loading) return;
    const epoch = fr.epoch || 0;
    fr.busy = true; fr.error = null; renderFriends();
    try {
      const msg = await fn();
      if (epoch === (fr.epoch || 0) && done) api.notify(typeof done === "function" ? done(msg) : done, true);
    } catch (error) {
      if (epoch === (fr.epoch || 0)) api.notify(socialMessage(error));
    } finally {
      if (epoch === (fr.epoch || 0)) { fr.busy = false; await loadFriends(true); }
    }
  };
  function personRow(name, status, ...buttons) {
    return ui.card(ui.head(api, name, 36), ui.el("div", { class: "grow" },
      ui.el("strong", { text: name }), ui.el("p", { class: "muted small", text: status || "Статус недоступний" })),
    ui.el("div", { class: "row-actions" }, ...buttons));
  }
  function actionButton(label, fn, primary = false) {
    const button = ui.button(label, fn, `button ${primary ? "primary" : "quiet"} compact`);
    button.disabled = !!(fr.busy || fr.loading);
    return button;
  }
  function removeFriend(r) {
    return async () => {
      const epoch = fr.epoch || 0;
      if (await ui.confirm("Видалення з друзів", `Видалити «${r.user}» з друзів Lunarix?`, "Видалити") && epoch === (fr.epoch || 0)) {
        await act(() => api.invoke("friend_remove", { id: r.id }), "Дружбу розірвано")();
      }
    };
  }
  function renderFriends() {
    if (!fr.list) return;
    ui.clear(fr.list);
    const d = fr.data, q = fr.search.value.trim().toLowerCase();
    const match = (n) => String(n).toLowerCase().includes(q);
    const locked = !!(fr.busy || fr.loading);
    fr.action.disabled = locked || (fr.tab !== "local" && !d?.linked);
    fr.find.hidden = fr.tab !== "users";
    fr.find.disabled = locked || !d?.linked || q.length < 2;
    fr.list.setAttribute("aria-busy", String(locked));
    const header = (text) => fr.list.append(ui.el("h2", { class: "list-heading", text }));
    if (fr.tab === "local") {
      const local = fr.localData;
      header("Ігрові друзі Minecraft (friends.json) — лише цей пристрій");
      if (!local) { fr.list.append(ui.empty("Не вдалося прочитати локальний список. Онови його.")); return; }
      fr.list.append(ui.el("p", { class: "muted small", text: `Файл: ${local.local_file || ""}` }));
      for (const name of (local.local || []).filter(match)) fr.list.append(personRow(name, "Локальний ігровий список",
        actionButton("Видалити з гри", act(() => api.invoke("local_friend_remove", { name })))));
      if (!(local.local || []).filter(match).length) fr.list.append(ui.empty("Список ігрових друзів порожній."));
      return;
    }
    if (fr.loading) { fr.list.append(ui.empty("Завантаження друзів…")); return; }
    if (fr.error) fr.list.append(ui.el("p", { class: "muted", role: "alert", text: fr.error }));
    if (!d) return;
    if (!d.linked) { fr.list.append(ui.empty(socialMessages.account_unlinked)); return; }
    fr.list.append(ui.el("p", { class: "muted small", text: `Підтверджений профіль: @${d.me}` }));
    if (d.truncated) fr.list.append(ui.empty("Показано перші 200 зв’язків; список може бути неповним."));
    if (fr.tab === "cloud") {
      const list = (d.friends || []).filter((r) => match(r.user));
      header(`Друзі акаунту Lunarix — ${(d.friends || []).length}`);
      if (!list.length) fr.list.append(ui.empty(q ? "Нічого не знайдено." : "Поки немає друзів. Знайди гравця та надішли заявку."));
      for (const r of list) fr.list.append(personRow(r.user, "Друг Lunarix · статус недоступний", actionButton("Видалити", removeFriend(r))));
    } else if (fr.tab === "requests") {
      header(`Вхідні заявки (${(d.incoming || []).length})`);
      if (!(d.incoming || []).length) fr.list.append(ui.empty("Немає нових вхідних заявок."));
      for (const r of (d.incoming || []).filter((r) => match(r.user))) fr.list.append(personRow(r.user, "Хоче додати тебе у друзі",
        actionButton("Прийняти", act(() => api.invoke("friend_request_accept", { id: r.id }), "Заявку прийнято"), true),
        actionButton("Відхилити", act(() => api.invoke("friend_request_delete", { id: r.id })))));
      header(`Надіслані заявки (${(d.outgoing || []).length})`);
      if (!(d.outgoing || []).length) fr.list.append(ui.empty("Немає надісланих заявок."));
      for (const r of (d.outgoing || []).filter((r) => match(r.user))) fr.list.append(personRow(r.user, "Очікує відповіді",
        actionButton("Скасувати", act(() => api.invoke("friend_request_delete", { id: r.id })))));
    } else {
      header("Знайти гравця");
      fr.list.append(ui.el("p", { class: "muted small", text: "Від 2 символів, до 20 підтверджених профілів. Без пошти та приватних даних." }));
      if (fr.results?.length === 0) fr.list.append(ui.empty("Гравців не знайдено."));
      for (const player of fr.results || []) {
        const name = player.username;
        const friend = (d.friends || []).find((r) => same(r.user, name));
        const incoming = (d.incoming || []).find((r) => same(r.user, name));
        const outgoing = (d.outgoing || []).find((r) => same(r.user, name));
        const actions = friend ? [actionButton("Видалити", removeFriend(friend))]
          : incoming ? [actionButton("Прийняти", act(() => api.invoke("friend_request_accept", { id: incoming.id })), true)]
            : outgoing ? [ui.el("span", { class: "badge", text: "Заявку надіслано" })]
              : [actionButton("Додати в друзі", act(() => api.invoke("friend_request_send", { target: name }), "Заявку надіслано"), true)];
        const row = personRow(name, player.display_name || "Публічний профіль", ...actions);
        row.append(ui.el("details", {}, ui.el("summary", { text: "Про гравця" }), ui.el("p", { text: player.bio || "Опису ще немає." })));
        fr.list.append(row);
      }
    }
  }
  function directAdd() {
    const name = fr.direct.value.trim();
    if (!name || fr.busy || fr.loading) return;
    if (fr.tab !== "local" && !fr.data?.linked) return;
    fr.direct.value = "";
    if (fr.tab === "local") act(() => api.invoke("local_friend_add", { name }), "Гравця додано лише в локальний friends.json")();
    else act(() => api.invoke("friend_request_send", { target: name }), "Заявку надіслано")();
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
      const actor = api.state.account?.id || null;
      if (fr.actor !== actor) { resetFriends(); fr.actor = actor; }
      const signed = Boolean(api.state.account);
      chat.signin.hidden = fr.signin.hidden = signed;
      chat.body.hidden = fr.body.hidden = !signed;
      if (!signed) { chat.loaded = false; ui.clear(fr.list); }
    }
  });
})();
