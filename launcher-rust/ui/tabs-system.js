// Console tab, UI language (Python `core/i18n.py`), extra settings (language,
// animated background, clear data), launcher/client update notices and the
// 60-second subscription refresh (Python `_subscription_tick`).
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const refs = {};
  // Python i18n keys that exist in the 2.3 UI: tab names and main labels.
  const LOCALES = {
    uk: { tab_home: "Головна", tab_profile: "Профіль", tab_alts: "Альт менеджер", tab_chat: "Глобальний чат", tab_configs: "Хмарні конфіги",
      tab_localcfg: "Локальні конфіги", tab_resourcepacks: "Ресурспаки", tab_friends: "Друзі", tab_mods: "Моди", tab_download: "Завантаження",
      tab_changelog: "Історія оновлень", tab_logs: "Консоль", tab_settings: "Налаштування", tab_account: "Акаунт",
      settings_lang: "Мова інтерфейсу (Language)", settings_game: "Гра та файли", settings_java: "Java та продуктивність", settings_display: "Вікно гри",
      settings_launcher: "Лаунчер", settings_save: "Зберегти налаштування", settings_clear_data: "Очистити всі дані та кеш",
      settings_clear_data_desc: "Очищає збережені налаштування лаунчера 2.3, кеш картинок, альти, профіль і сесію, після чого перезапускає лаунчер. Файли Python-лаунчера не змінюються.",
      settings_clear_confirm: "Ви впевнені, що хочете очистити всі дані та кеш лаунчера? Налаштування, кеш зображень та збережена сесія будуть видалені, після чого лаунчер перезапуститься.",
      animated: "Живий анімований фон", btn_copy_logs: "Копіювати", btn_copied: "✓ Скопійовано!", btn_clear_logs: "Очистити", nav_caption: "Твій простір для гри" },
    en: { tab_home: "Home", tab_profile: "Profile", tab_alts: "Alt Manager", tab_chat: "Global Chat", tab_configs: "Cloud Configs",
      tab_localcfg: "Local Configs", tab_resourcepacks: "Resource Packs", tab_friends: "Friends", tab_mods: "Mods", tab_download: "Download",
      tab_changelog: "Changelog", tab_logs: "Console", tab_settings: "Settings", tab_account: "Account",
      settings_lang: "Interface language", settings_game: "Game and files", settings_java: "Java and performance", settings_display: "Game window",
      settings_launcher: "Launcher", settings_save: "Save settings", settings_clear_data: "Clear all data and cache",
      settings_clear_data_desc: "Clears saved launcher 2.3 settings, image cache, alts, profile and session, then restarts the launcher. Python launcher files are not touched.",
      settings_clear_confirm: "Are you sure you want to clear all launcher data and cache? Settings, image cache and the saved session will be removed and the launcher will restart.",
      animated: "Live animated background", btn_copy_logs: "Copy", btn_copied: "✓ Copied!", btn_clear_logs: "Clear", nav_caption: "Your space to play" },
    ru: { tab_home: "Главная", tab_profile: "Профиль", tab_alts: "Альт менеджер", tab_chat: "Глобальный чат", tab_configs: "Облачные конфиги",
      tab_localcfg: "Локальные конфиги", tab_resourcepacks: "Ресурспаки", tab_friends: "Друзья", tab_mods: "Моды", tab_download: "Скачать",
      tab_changelog: "Обновления", tab_logs: "Консоль", tab_settings: "Настройки", tab_account: "Аккаунт",
      settings_lang: "Язык интерфейса (Language)", settings_game: "Игра и файлы", settings_java: "Java и производительность", settings_display: "Окно игры",
      settings_launcher: "Лаунчер", settings_save: "Сохранить настройки", settings_clear_data: "Очистить все данные и кэш",
      settings_clear_data_desc: "Очищает сохранённые настройки лаунчера 2.3, кэш картинок, альты, профиль и сессию, после чего перезапускает лаунчер. Файлы Python-лаунчера не меняются.",
      settings_clear_confirm: "Вы уверены, что хотите очистить все данные и кэш лаунчера? Настройки, кэш изображений и сохранённая сессия будут удалены, после чего лаунчер перезапустится.",
      animated: "Живой анимированный фон", btn_copy_logs: "Копировать", btn_copied: "✓ Скопировано!", btn_clear_logs: "Очистить", nav_caption: "Твоё пространство для игры" }
  };
  let lang = "uk";
  const t = (key) => LOCALES[lang]?.[key] ?? LOCALES.uk[key] ?? key;
  function applyLanguage() {
    document.documentElement.lang = lang;
    for (const button of document.querySelectorAll("nav [data-tab]")) {
      const label = t(`tab_${button.dataset.tab}`);
      const node = [...button.childNodes].reverse().find((n) => n.nodeType === Node.TEXT_NODE && n.textContent.trim());
      if (node && label) node.textContent = label;
    }
    for (const id of ["home", "settings", "account"]) document.querySelector(`#page-${id} h1`)?.setAttribute("data-i18n", `tab_${id}`);
    for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = t(el.dataset.i18n);
    const legends = document.querySelectorAll("#settings-form legend");
    ["settings_game", "settings_java", "settings_display", "settings_launcher"].forEach((key, i) => { if (legends[i]) legends[i].textContent = t(key); });
    const save = document.querySelector('#settings-form button[type="submit"]');
    if (save) save.textContent = t("settings_save");
    const caption = document.querySelector(".nav-caption");
    if (caption) caption.textContent = t("nav_caption");
    if (api?.state.tab) document.getElementById("breadcrumb").textContent = t(`tab_${api.state.tab}`);
  }
  function mountLogs() {
    const page = ui.page("logs", "Події лаунчера та гри · секрети приховано", "Консоль");
    refs.copy = ui.button(t("btn_copy_logs"), async () => {
      const value = api.state.logs.join("\n");
      try { await navigator.clipboard.writeText(value); refs.copy.textContent = t("btn_copied"); }
      catch { api.notify("Не вдалося скопіювати журнал."); }
      setTimeout(() => { refs.copy.textContent = t("btn_copy_logs"); }, 1800);
    }, "button compact");
    refs.clear = ui.button(t("btn_clear_logs"), () => document.getElementById("clear-log").click(), "button quiet compact");
    refs.console = ui.el("pre", { class: "console-output", tabindex: "0", "aria-label": "Консоль лаунчера" });
    page.querySelector(".heading-actions").append(refs.copy, refs.clear);
    page.append(refs.console);
  }
  function mountSettingsExtras() {
    const form = document.getElementById("settings-form");
    refs.lang = ui.el("select", { name: "lang", "aria-label": "Мова інтерфейсу" },
      ui.el("option", { value: "uk", text: "Українська" }), ui.el("option", { value: "en", text: "English" }), ui.el("option", { value: "ru", text: "Русский" }));
    refs.animated = ui.el("input", { type: "checkbox", name: "animated_background" });
    const section = ui.el("fieldset", { class: "settings-section" }, ui.el("legend", { text: "Лаунчер" }),
      ui.el("label", {}, ui.el("span", { "data-i18n": "settings_lang", text: t("settings_lang") }), refs.lang),
      ui.el("label", { class: "check-label" }, refs.animated, ui.el("span", { "data-i18n": "animated", text: t("animated") })));
    form.querySelector(".form-footer").before(section);
    const clear = ui.el("section", { class: "settings-section danger-zone" },
      ui.el("h2", { "data-i18n": "settings_clear_data", text: t("settings_clear_data") }),
      ui.el("p", { class: "muted small", "data-i18n": "settings_clear_data_desc", text: t("settings_clear_data_desc") }),
      ui.button(t("settings_clear_data"), clearData, "button danger-button"));
    form.after(clear);
    refs.lang.addEventListener("change", () => { lang = refs.lang.value; applyLanguage(); });
    refs.animated.addEventListener("change", () => document.body.classList.toggle("animated-bg", refs.animated.checked));
  }
  async function clearData() {
    if (!(await ui.confirm(t("settings_clear_data"), t("settings_clear_confirm"), t("settings_clear_data")))) return;
    api.operation("settings", () => api.invoke("clear_data"));
  }
  function mountUpdateBanner() {
    refs.banner = ui.el("div", { class: "update-banner", role: "status", hidden: true });
    document.querySelector(".workspace").before(refs.banner);
  }
  function showBanner(textValue, action, label) {
    ui.clear(refs.banner).append(ui.el("span", { text: textValue }), action ? ui.button(label, action, "button primary compact") : null,
      ui.el("button", { class: "text-button", type: "button", "aria-label": "Закрити", text: "×", onclick: () => { refs.banner.hidden = true; } }));
    refs.banner.hidden = false;
  }
  async function checkUpdates() {
    try {
      const update = await api.invoke("launcher_update_check");
      if (update?.version) {
        showBanner(`Доступна нова версія лаунчера ${update.version}.`, async () => {
          if (!(await ui.confirm("Оновити лаунчер", `Завантажити ${update.version}, перевірити контрольну суму та перезапустити лаунчер?`, "Оновити зараз", false))) return;
          api.operation("refresh", () => api.invoke("launcher_update_apply"));
        }, "Оновити зараз");
        return;
      }
    } catch { /* offline: no banner */ }
    await checkClient();
  }
  async function checkClient() {
    if (!api.state.clientKnown || !api.state.client?.installed) return;
    try {
      const update = await api.invoke("client_update_check");
      if (update?.available) {
        showBanner(`Доступне оновлення клієнта (${update.version})!`, () => document.getElementById("update-client").click(), "Оновити клієнт");
        api.log(`Доступне оновлення клієнта: ${update.version}`);
      }
    } catch { /* not fatal */ }
  }
  (window.LunarixExtensions ||= []).push({
    tabs: [{ id: "logs", label: "Консоль" }],
    mount(context) {
      api = context;
      mountLogs();
      mountSettingsExtras();
      mountUpdateBanner();
      setTimeout(() => { if (api.state.bridge) checkUpdates(); }, 4000);
      // The UI is alive: the previous exe kept by a self-update can go now.
      setTimeout(() => { if (api.state.bridge) api.invoke("cleanup_update_leftovers").catch(() => {}); }, 10000);
      setInterval(async () => {
        if (!api.state.bridge || !api.state.account || api.locked()) return;
        try { api.state.subscription = await api.invoke("my_subscription"); }
        catch { api.state.subscription = null; } // fail closed, like Python
        api.render();
      }, 60000);
    },
    enter() { applyLanguage(); if (api.state.tab === "logs") refs.console.scrollTop = refs.console.scrollHeight; },
    logged(logs) {
      if (!refs.console) return;
      const atBottom = refs.console.scrollHeight - refs.console.scrollTop - refs.console.clientHeight < 40;
      refs.console.textContent = logs.length ? logs.join("\n") : "Журнал порожній.";
      if (atBottom) refs.console.scrollTop = refs.console.scrollHeight;
    },
    settingsLoaded(settings) {
      lang = ["uk", "en", "ru"].includes(settings?.lang) ? settings.lang : "uk";
      refs.lang.value = lang;
      refs.animated.checked = settings?.animated_background === true;
      document.body.classList.toggle("animated-bg", refs.animated.checked);
      applyLanguage();
    },
    beforeSaveSettings(settings) {
      return { ...settings, lang: refs.lang.value, animated_background: refs.animated.checked };
    }
  });
})();
