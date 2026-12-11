(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const extensions = window.LunarixExtensions || [];
  const tabLabels = { home: "Головна", settings: "Налаштування", account: "Акаунт" };
  const settingsForm = $("settings-form");
  const authForm = $("auth-form");
  const state = {
    bridge: false, busy: "initializing", running: false, stopping: false, installing: false,
    cancelRequested: false, account: null, subscription: null, settings: null,
    client: { installed: false, version: null }, clientKnown: false, clientUpdate: null,
    manifest: null, authMode: "login", logs: [], dirty: false, unlisten: []
  };
  const text = (id, value) => { $(id).textContent = String(value ?? "—"); };
  const scalar = (value, fallback = "—") =>
    ["string", "number"].includes(typeof value) ? String(value).slice(0, 256) : fallback;
  const locked = () => !state.bridge || Boolean(state.busy) || state.running;
  const banned = () => Boolean(state.account?.ban);
  const needsSecondFactor = () => Boolean(state.account && state.account.second_factor?.satisfied === false);
  const entitled = () => Boolean(state.account && !banned() && !needsSecondFactor() && state.subscription?.active === true);
  // Shared ban contract: banned_until NULL = forever.
  function banText() {
    const ban = state.account?.ban;
    if (!ban) return "";
    const date = ban.until ? new Date(ban.until) : null;
    const until = ban.forever || !date || Number.isNaN(date.getTime()) ? "назавжди" : `до ${date.toLocaleString("uk-UA", { dateStyle: "medium", timeStyle: "short" })}`;
    return `Ваш акаунт заблоковано, зверніться в підтримку. ${ban.reason ? `Причина: ${scalar(ban.reason, "")}. ` : ""}Блокування ${until}.`;
  }

  // Only curated UI messages reach alerts; backend errors can contain URLs/tokens.
  function safeError(error) {
    const value = typeof error === "string" ? error : String(error?.message || "");
    if (/cancel|скасован/i.test(value)) return "Операцію скасовано.";
    if (/заблоковано/i.test(value)) return banText() || "Ваш акаунт заблоковано, зверніться в підтримку.";
    if (/двофакторн/i.test(value)) return "Підтвердь вхід кодом двофакторного захисту у вкладці «Акаунт».";
    if (/акаунт\s+уже\s+існує|(?:user|account|email).*already.*(?:registered|exists)|already.*registered|user_already_exists|email_exists|duplicate.*email/i.test(value)) return "акаунт уже існує";
    if (/invalid.login|invalid.credentials|invalid password|невірн/i.test(value)) return "Перевір пошту й пароль та спробуй ще раз.";
    if (/email.*confirm|confirm.*email/i.test(value)) return "Підтвердь електронну пошту й повтори вхід.";
    if (/subscription|entitlement|підписк/i.test(value)) return "Немає підтвердженої активної підписки. Перевір доступ у вкладці «Акаунт».";
    if (/expired|unauthorized|jwt|session|сесі/i.test(value)) return "Сесію не вдалося підтвердити. Увійди в акаунт ще раз.";
    if (/network|connect|timeout|fetch|dns|мереж/i.test(value)) return "Не вдалося з’єднатися із сервером. Перевір інтернет і повтори дію.";
    if (/java/i.test(value)) return "Не вдалося запустити Java. Перевір шлях у налаштуваннях.";
    if (/space|disk|permission|access.denied/i.test(value)) return "Перевір вільне місце й доступ до папки гри.";
    // Installer errors keep the failing path in the cause chain; show it without URLs.
    const installing = value.match(/installing\s+([^:\n]{1,120})/i);
    if (installing) return `Не вдалося завантажити файл клієнта: ${redact(installing[1]).trim()}. Деталі — у журналі роботи.`;
    if (/manifest|маніфест|release|sha|hash|version/i.test(value)) return "Не вдалося отримати дані про оновлення. Гра працює, спробуй «Оновити стан» пізніше.";
    return "Не вдалося виконати дію. Перевір з’єднання й налаштування та спробуй ще раз.";
  }
  function redact(value) {
    return String(value ?? "")
      .replace(/(?:Bearer\s+)[^\s"',;]+/gi, "Bearer [приховано]")
      .replace(/((?:authorization|proxy-authorization)\s*["']?\s*[:=]\s*["']?)(?:(?:Bearer|Basic)\s+)?[^\s"',;}]+/gi, "$1[приховано]")
      .replace(/((?:access[_-]?token|refresh[_-]?token|token|api[_-]?key|apikey|password|passwd|secret|service[_-]?role|--accessToken)\s*["']?\s*[:= ]\s*["']?)[^\s"'&,;}]+/gi, "$1[приховано]")
      .replace(/https?:\/\/[^\s"'<>]+/gi, (url) => url.replace(/\/\/[^/@\s]+:[^/@\s]+@/, "//[приховано]@").replace(/[?#].*$/, "?[приховано]"))
      .replace(/eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+/g, "[приховано]")
      .replace(/[A-Za-z0-9_+/=-]{40,}(?:\.[A-Za-z0-9_+/=-]+)*/g, "[приховано]")
      .slice(0, 2000);
  }
  // Raw backend reason, redacted, for the log only (never for alerts).
  function errorText(error) {
    const value = typeof error === "string" ? error : error?.message || (error && typeof error === "object" ? JSON.stringify(error) : String(error ?? ""));
    return redact(value || "невідома помилка");
  }
  // Startup/refresh steps: tell the user which step failed, not only a generic text.
  const step = (name, promise) => Promise.resolve(promise).catch((error) => { throw { step: name, error }; });
  function stepFailure(reason) {
    if (reason && typeof reason === "object" && "step" in reason) {
      log(`Крок «${reason.step}» не вдався: ${errorText(reason.error)}`);
      return `${reason.step}: ${safeError(reason.error)}`;
    }
    log(`Помилка: ${errorText(reason)}`);
    return safeError(reason);
  }
  function notify(message, success = false) {
    text("notice-text", message);
    $("notice").classList.toggle("success", success);
    $("notice").hidden = false;
  }
  function log(message) {
    state.logs.push(`[${new Date().toLocaleTimeString("uk-UA")}] ${redact(message)}`);
    if (state.logs.length > 300) state.logs.shift();
    const output = $("log-output");
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 40;
    output.textContent = state.logs.join("\n");
    text("log-count", state.logs.length);
    if (atBottom) output.scrollTop = output.scrollHeight;
    for (const extension of extensions) extension.logged?.(state.logs);
  }
  function tab(name) {
    if (!document.getElementById(`page-${name}`)) return;
    for (const page of document.querySelectorAll(".page")) page.hidden = page.id !== `page-${name}`;
    for (const button of document.querySelectorAll("nav [data-tab]")) {
      const selected = button.dataset.tab === name;
      button.classList.toggle("active", selected);
      if (selected) button.setAttribute("aria-current", "page");
      else button.removeAttribute("aria-current");
    }
    text("breadcrumb", tabLabels[name] || name);
    state.tab = name;
    for (const extension of extensions) {
      Promise.resolve(extension.enter?.(name)).catch(() => notify("Не вдалося завантажити вкладку. Спробуй оновити її."));
    }
  }
  function render() {
    const disabled = locked();
    document.querySelectorAll("[data-lock], #settings-form input, #auth-form input").forEach((el) => { el.disabled = disabled; });
    const active = entitled();
    const busyLabel = {
      initializing: "Підготовка…", install: "Встановлення…", launch: "Підготовка запуску…",
      login: "Вхід…", signup: "Реєстрація…", recover: "Надсилання листа…",
      settings: "Збереження…", subscription: "Перевірка підписки…",
      refresh: "Перевірка оновлень…", java: "Перевірка Java…", logout: "Вихід…"
    }[state.busy] || "Виконуємо дію…";
    const status = !state.bridge ? "Потрібен застосунок Lunarix" : state.running ? "Гра запущена" : state.busy ? busyLabel : "Готово до роботи";
    text("global-status-text", status);
    text("rail-status", state.running ? "Гра запущена" : state.installing ? "Встановлюємо клієнт" : state.bridge ? "Лаунчер готовий" : "Немає з’єднання");
    text("footer-status", status);
    $("rail-dot").style.background = state.bridge ? "var(--cyan)" : "var(--warning)";
    const name = scalar(state.account?.username, "Гравець");
    text("rail-name", state.account ? name : "Гість");
    text("rail-avatar", state.account ? name.charAt(0).toUpperCase() : "L");
    text("rail-account", state.account ? active ? "Доступ відкрито" : "Перевір доступ" : "Увійти");
    text("hero-version", state.manifest?.minecraft_version ? `Minecraft ${scalar(state.manifest.minecraft_version)}` : "Lunarix Client");
    text("client-heading", state.running ? "Гра триває" : !state.clientKnown ? "Стан клієнта невідомий" : state.client.installed ? "Клієнт встановлено" : "Почни з встановлення");
    text("client-badge", state.clientKnown ? state.client.installed ? "Встановлено" : "Не встановлено" : "Перевір стан");
    $("client-badge").classList.toggle("good", state.clientKnown && state.client.installed);
    text("client-description", state.running ? "Гарної гри! Лаунчер дочекається завершення сесії." : state.client.installed ? `Встановлена версія: ${scalar(state.client.version)}. Можна починати.` : "Лаунчер завантажить необхідні файли у папку гри.");
    // Manifest client_version is not the GitHub release tag. Never compare them.
    const update = state.clientKnown && state.client.installed && state.clientUpdate?.available === true ? state.clientUpdate : null;
    const playLabel = state.running ? state.stopping ? "Закриваємо гру…" : "Закрити гру" : state.busy === "launch" ? "Запускаємо…" : state.installing ? "Встановлення…" : !state.clientKnown ? "Перевір стан клієнта" : update ? "Оновити й грати" : state.client.installed ? "Грати" : "Встановити клієнт";
    text("play-label", playLabel);
    $("play-button").classList.toggle("stop-button", state.running);
    $("play-button").title = state.running ? "Надіслати грі запит на закриття" : "";
    $("play-button").setAttribute("aria-label", playLabel);
    $("play-button").firstElementChild.firstElementChild.setAttribute("d", state.running ? "M7 7h10v10H7z" : "m9 5 11 7-11 7V5Z");
    $("update-button").hidden = !update || state.running;
    $("update-button").disabled = disabled || !active || state.dirty;
    if (update) {
      text("update-label", `Оновити до ${scalar(update.version, "нової версії")}`);
      $("update-button").title = `Доступне оновлення клієнта: ${scalar(update.version)}`;
    }
    $("play-button").disabled = state.running ? state.stopping : disabled || !active || !state.clientKnown || state.dirty;
    text("launch-hint", banned() ? banText() : needsSecondFactor() ? "Підтвердь вхід кодом двофакторного захисту у вкладці «Акаунт»." : state.dirty ? "Спочатку збережи зміни у налаштуваннях." : active ? update ? `Доступне оновлення клієнта ${scalar(update.version)}. Онови, щоб грати на актуальній версії.` : state.settings ? `Гравець: ${scalar(state.settings.username)} · ${scalar(state.settings.ram_gb)} ГБ RAM` : "Перевір налаштування перед запуском." : "Для встановлення й запуску потрібна активна підписка.");
    text("access-title", banned() ? "Акаунт заблоковано" : !state.account ? "Увійди в акаунт" : active ? "Підписка активна" : "Доступ не підтверджено");
    text("access-description", banned() ? banText() : !state.account ? "Перевір підписку, щоб встановити клієнт і почати гру." : active ? "Встановлення та запуск клієнта доступні." : "Онови стан підписки у своєму акаунті.");
    text("access-action", state.account ? "Переглянути підписку →" : "Перейти до акаунта →");
    $("cancel-install").hidden = !state.installing;
    $("cancel-install").disabled = !state.installing || state.cancelRequested;
    text("cancel-install", state.cancelRequested ? "Скасовуємо…" : "Скасувати встановлення");
    $("signed-out").hidden = Boolean(state.account);
    $("signed-in").hidden = !state.account;
    text("account-badge", state.account ? "Вхід виконано" : "Без входу");
    if (state.account) {
      text("account-name", name);
      text("account-avatar", name.charAt(0).toUpperCase());
      text("account-email", scalar(state.account.email));
      text("account-id", `ID: ${scalar(state.account.id)}`);
    }
    text("subscription-title", banned() ? "Акаунт заблоковано" : active ? "Доступ відкрито" : state.subscription ? "Підписка неактивна" : "Доступ не підтверджено");
    text("subscription-badge", active ? "Активна" : "Немає доступу");
    $("subscription-badge").classList.toggle("good", active);
    text("subscription-description", banned() ? banText() : active ? "Можеш встановлювати й запускати Lunarix. Доступ перевіряється перед кожною дією." : "Онови стан після оформлення або продовження підписки.");
    const lifetime = active && String(state.subscription?.plan || "").trim().toLowerCase() === "lifetime";
    text("subscription-plan", lifetime ? "Назавжди" : scalar(state.subscription?.plan));
    text("subscription-days", lifetime ? "∞" : Number.isFinite(state.subscription?.days_left) ? Math.max(0, state.subscription.days_left) : "—");
    const date = state.subscription?.expires_at ? new Date(state.subscription.expires_at) : null;
    text("subscription-expiry", lifetime ? "Назавжди" : date && !Number.isNaN(date.getTime()) ? date.toLocaleDateString("uk-UA") : "—");
    text("settings-state", state.dirty ? "Є незбережені зміни" : "Застосовуються після збереження");
    for (const extension of extensions) extension.render?.();
  }
  async function invoke(command, args = {}) {
    if (!state.bridge) throw new Error("bridge unavailable");
    return window.__TAURI__.core.invoke(command, args);
  }
  async function operation(kind, work) {
    if (locked()) return;
    state.busy = kind;
    $("notice").hidden = true;
    render();
    try { await work(); }
    catch (error) {
      const message = stepFailure(error);
      notify(message);
      if (kind === "install" || kind === "launch" || kind === "refresh") {
        updateProgress({ message, percent: null });
      }
      log("Дію не завершено. Дивись повідомлення у лаунчері.");
    }
    finally {
      state.busy = null;
      render();
      // Auth replaces an entire view. Do not strand keyboard focus in hidden UI.
      if (!$("page-account").hidden) {
        if (kind === "logout" && !state.account) authForm.elements.email.focus();
        if ((kind === "login" || kind === "signup") && state.account) { $("account-name").tabIndex = -1; $("account-name").focus(); }
      }
      if (kind === "refresh") {
        text("progress-detail", "Подробиці — у журналі роботи.");
      }
    }
  }
  function fillSettings(settings) {
    if (!settings || typeof settings !== "object") throw new Error("invalid settings");
    state.settings = settings;
    for (const name of ["java_path", "game_dir", "username", "jvm_args", "ram_gb", "width", "height"]) settingsForm.elements[name].value = settings[name] ?? "";
    settingsForm.elements.fullscreen.checked = settings.fullscreen === true;
    state.dirty = false;
    for (const extension of extensions) extension.settingsLoaded?.(settings);
  }
  async function syncAuthSettings() {
    // Root changes username after auth. Apply it immediately so even a failed
    // read cannot let a stale Player field overwrite the authenticated nickname.
    const username = state.account?.username;
    if (typeof username === "string" && username) {
      if (state.settings) state.settings = { ...state.settings, username };
      settingsForm.elements.username.value = username;
    }
    const settings = await invoke("get_settings");
    if (state.dirty && state.settings) {
      // Preserve other unsaved edits when only the account nickname changed.
      state.settings = { ...state.settings, username: settings.username };
      settingsForm.elements.username.value = settings.username;
    } else fillSettings(settings);
  }
  async function finishAuth() {
    // Wait for both even when one rejects; controls stay locked throughout.
    const results = await Promise.allSettled([syncAuthSettings(), subscription()]);
    const failed = results.find((result) => result.status === "rejected");
    if (failed) throw failed.reason;
  }
  async function readClient() {
    state.clientKnown = false;
    const value = await invoke("client_status");
    if (!value || typeof value.installed !== "boolean") throw new Error("invalid client status");
    state.client = value;
    state.clientKnown = true;
  }
  // Patch notice on the play row: an installed client can be out of date.
  async function readClientUpdate() {
    state.clientUpdate = null;
    if (!state.clientKnown || !state.client.installed) return;
    try {
      const value = await invoke("client_update_check");
      state.clientUpdate = value && value.available === true ? value : null;
      if (state.clientUpdate) log(`Доступне оновлення клієнта: ${scalar(state.clientUpdate.version)}`);
    } catch { /* offline: keep the plain play button */ }
  }
  async function subscription() {
    state.subscription = null; // Fail closed, including a rejected refresh.
    render();
    if (state.account) state.subscription = await invoke("my_subscription");
    render();
    if (banned()) notify(banText());
  }
  function setMode(mode) {
    if (!["login", "signup", "recover"].includes(mode)) return;
    state.authMode = mode;
    const signup = mode === "signup", recover = mode === "recover";
    $("auth-username-label").hidden = !signup;
    authForm.elements.username.required = signup;
    authForm.elements.username.disabled = !signup || locked();
    $("auth-password-label").hidden = recover;
    authForm.elements.password.required = !recover;
    authForm.elements.password.disabled = recover || locked();
    authForm.elements.password.value = "";
    authForm.elements.password.autocomplete = signup ? "new-password" : "current-password";
    $("remember-label").hidden = mode !== "login";
    text("auth-title", { login: "З поверненням", signup: "Створи свій акаунт", recover: "Віднови доступ" }[mode]);
    text("auth-description", { login: "Увійди, щоб продовжити гру з Lunarix.", signup: "Після реєстрації перевір свою пошту.", recover: "Надішлемо лист із подальшими інструкціями." }[mode]);
    text("auth-submit", { login: "Увійти", signup: "Зареєструватися", recover: "Надіслати лист" }[mode]);
    document.querySelectorAll("[data-auth-mode]").forEach((el) => {
      el.classList.toggle("active", el.dataset.authMode === mode);
      el.setAttribute("aria-pressed", String(el.dataset.authMode === mode));
    });
  }
  function updateProgress(payload) {
    if (!payload || typeof payload !== "object") return;
    text("progress-message", redact(payload.message || payload.phase || "Виконуємо дію…"));
    const percent = typeof payload.percent === "number" && Number.isFinite(payload.percent) ? Math.max(0, Math.min(100, payload.percent)) : null;
    if (percent === null) { $("progress-bar").removeAttribute("value"); text("progress-percent", ""); }
    else { $("progress-bar").value = percent; text("progress-percent", `${Math.round(percent)}%`); }
    const formatBytes = (bytes) => `${(bytes / 1024 / 1024).toLocaleString("uk-UA", { maximumFractionDigits: 1 })} МБ`;
    text("progress-detail", Number.isFinite(payload.downloaded) && Number.isFinite(payload.total) && payload.total > 0 ? `${formatBytes(Math.max(0, payload.downloaded))} / ${formatBytes(payload.total)}` : state.installing ? "Не закривай лаунчер до завершення." : "Подробиці — у журналі роботи.");
  }
  async function play(forceInstall = false) {
    if (locked() || !entitled() || !state.clientKnown || state.dirty) return;
    // "Грати" with a pending client update installs it first, then launches.
    const pendingUpdate = !forceInstall && state.client.installed && state.clientUpdate?.available === true;
    const install = forceInstall || !state.client.installed || pendingUpdate;
    const launchAfter = !forceInstall && state.client.installed;
    await operation(install && !launchAfter ? "install" : "launch", async () => {
      await subscription();
      if (!entitled()) { tab("account"); throw new Error("subscription inactive"); }
      let cancelled = false;
      if (install) {
        state.installing = true;
        state.cancelRequested = false;
        render();
        updateProgress({ message: pendingUpdate ? "Оновлюємо клієнт…" : "Готуємо встановлення…", percent: 0 });
        try {
          const result = await invoke("install_client");
          log(`Встановлення завершено. Версія: ${scalar(result?.version)}.`);
          updateProgress({ message: "Встановлення завершено", percent: 100 });
        } finally {
          cancelled = state.cancelRequested;
          state.installing = false;
          state.cancelRequested = false;
          // Re-read even after cancellation; partial files are not a ready client.
          try { await readClient(); } catch { state.clientKnown = false; }
          // A fresh install is current: drop a stale update notice.
          state.clientUpdate = null;
        }
        if (cancelled) return;
      }
      if (launchAfter) {
        text("progress-message", "Гру запущено. Чекаємо завершення сесії.");
        log("Запускаємо гру.");
        try { await invoke("launch_game"); log("Ігрову сесію завершено."); text("progress-message", "Гру закрито. До нової сесії!"); }
        finally { state.running = false; state.stopping = false; }
      } else {
        notify("Клієнт встановлено. Можна починати гру.", true);
      }
    });
  }
  // Extensions mount once; navigation stays available even while commands wait.
  for (const extension of extensions) {
    extension.mount?.({ invoke, operation, notify, state, tab, log, render, safeError, redact, locked, finishAuth,
      refreshSettings: async () => { fillSettings(await invoke("get_settings")); render(); } });
    for (const item of extension.tabs || []) tabLabels[item.id] = item.label;
  }
  const order = ["home", "profile", "alts", "chat", "configs", "localcfg", "resourcepacks", "friends", "mods", "download", "logs", "settings", "account"];
  const nav = document.querySelector("nav");
  const icons = {
    profile: "M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM4 21v-2a8 8 0 0 1 16 0v2",
    alts: "M3 6h18M3 12h18M3 18h18M7 3v18",
    chat: "M3 4h18v13H9l-6 4V4Z",
    configs: "M7 17H6a4 4 0 0 1-1-8 7 7 0 0 1 13-2 5 5 0 0 1 0 10h-1M12 12v9m-3-3 3 3 3-3",
    localcfg: "M5 3h10l4 4v14H5V3Zm9 0v5h5M8 12h8m-8 4h8",
    resourcepacks: "m12 3 9 5-9 5-9-5 9-5ZM3 8v9l9 5 9-5V8M12 13v9",
    friends: "M8 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM1 21v-2a7 7 0 0 1 14 0v2m1-16a4 4 0 0 1 0 8m2 2a6 6 0 0 1 5 6",
    mods: "M9 3h6v5h6v6h-6v7H9v-7H3V8h6V3Z",
    download: "M12 3v12m-5-5 5 5 5-5M4 17v4h16v-4",
    logs: "M4 4h16v16H4V4Zm4 5 3 3-3 3m5 0h4"
  };
  for (const id of order) {
    let button = nav.querySelector(`[data-tab="${id}"]`);
    if (!button && tabLabels[id]) {
      button = document.createElement("button");
      button.className = "nav-item";
      button.dataset.tab = id;
      const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
      svg.setAttribute("viewBox", "0 0 24 24");
      svg.setAttribute("aria-hidden", "true");
      const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
      path.setAttribute("d", icons[id] || icons.localcfg);
      svg.append(path);
      button.append(svg, document.createTextNode(tabLabels[id]));
    }
    if (button) nav.append(button);
  }
  document.querySelectorAll("[data-tab]").forEach((el) => el.addEventListener("click", () => tab(el.dataset.tab)));
  document.querySelector(".brand").addEventListener("click", (event) => { event.preventDefault(); tab("home"); });
  document.querySelectorAll("[data-auth-mode]").forEach((el) => el.addEventListener("click", () => { if (!locked()) setMode(el.dataset.authMode); }));
  $("dismiss-notice").addEventListener("click", () => { $("notice").hidden = true; });
  $("clear-log").addEventListener("click", () => { state.logs = []; text("log-output", "Журнал очищено."); text("log-count", 0); for (const extension of extensions) extension.logged?.(state.logs); });
  async function stopGame() {
    if (!state.running || state.stopping) return;
    state.stopping = true;
    render();
    text("progress-message", "Закриваємо гру…");
    try {
      await invoke("stop_game");
      log("Надіслано запит на закриття гри. Чекаємо виходу.");
    } catch (error) {
      log(`Не вдалося закрити гру: ${errorText(error)}`);
      notify("Не вдалося закрити гру. Закрий її вручну або спробуй ще раз.");
    } finally {
      state.stopping = false;
      render();
    }
  }
  $("play-button").addEventListener("click", () => { if (state.running) stopGame(); else play(); });
  $("update-button").addEventListener("click", () => play(true));
  $("open-folder").addEventListener("click", () => operation("folder", () => invoke("open_game_folder")));
  $("refresh-client").addEventListener("click", () => operation("refresh", async () => {
    const results = await Promise.allSettled([
      step("Стан клієнта", readClient()),
      step("Дані оновлень", invoke("fetch_manifest").then((manifest) => { state.manifest = manifest; }))
    ]);
    await readClientUpdate();
    const failed = results.find((result) => result.status === "rejected");
    if (failed) throw failed.reason;
    text("progress-message", "Стан клієнта оновлено.");
    render();
  }));
  $("cancel-install").addEventListener("click", async () => {
    if (!state.installing || state.cancelRequested) return;
    state.cancelRequested = true;
    render();
    try { await invoke("cancel"); text("progress-message", "Скасовуємо встановлення…"); }
    catch (error) { state.cancelRequested = false; notify(safeError(error)); render(); }
  });
  settingsForm.addEventListener("input", () => { state.dirty = true; render(); });
  settingsForm.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!settingsForm.reportValidity()) return;
    const fields = settingsForm.elements;
    let settings = {
      ...state.settings,
      java_path: fields.java_path.value.trim(), game_dir: fields.game_dir.value.trim(),
      username: fields.username.value.trim(), jvm_args: fields.jvm_args.value.trim(),
      ram_gb: Number(fields.ram_gb.value), fullscreen: fields.fullscreen.checked,
      width: Number(fields.width.value), height: Number(fields.height.value)
    };
    for (const extension of extensions) settings = extension.beforeSaveSettings?.(settings) || settings;
    if (!settings.username || !settings.game_dir || ![settings.ram_gb, settings.width, settings.height].every(Number.isSafeInteger)) { notify("Перевір нікнейм, папку гри й числові значення."); return; }
    operation("settings", async () => {
      await invoke("save_settings", { settings });
      fillSettings(settings);
      await readClient();
      notify("Налаштування збережено.", true);
    });
  });
  $("detect-java").addEventListener("click", () => operation("java", async () => {
    const result = await invoke("detect_java");
    settingsForm.elements.java_path.value = typeof result === "string" ? result : "";
    state.dirty = true;
    text("java-result", "Java знайдено. Збережи налаштування, щоб застосувати шлях.");
  }));
  $("check-java").addEventListener("click", () => operation("java", async () => {
    const result = await invoke("check_java", { javaPath: settingsForm.elements.java_path.value.trim() });
    text("java-result", redact(result));
  }));
  authForm.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!authForm.reportValidity()) return;
    const email = authForm.elements.email.value.trim();
    const password = authForm.elements.password.value;
    const username = authForm.elements.username.value.trim();
    const remember = authForm.elements.remember.checked;
    const mode = state.authMode;
    operation(mode, async () => {
      try {
        if (mode === "login") {
          try { state.account = await invoke("login", { email, password, remember }); }
          catch (error) {
            // Unconfirmed signup: switch to the 6-digit code step and resend.
            if (/Пошту не підтверджено/.test(String(error?.message || error))) {
              state.pendingEmail = { email, remember, resentAt: 0 };
              for (const extension of extensions) extension.pendingCode?.(true);
              return;
            }
            throw error;
          }
          await finishAuth();
          notify(needsSecondFactor() ? "Пароль правильний. Підтвердь вхід кодом двофакторного захисту." : "Вхід виконано.", true);
        } else if (mode === "signup") {
          const result = await invoke("signup", { email, password, username });
          if (result?.account) {
            state.account = result.account;
            await finishAuth();
          }
          setMode("login");
          if (!state.account && result?.confirmation_required) {
            state.pendingEmail = { email, remember: true, resentAt: Date.now() };
            for (const extension of extensions) extension.pendingCode?.(false);
          }
          notify(state.account ? "Акаунт створено. Вхід виконано." : "Ми надіслали 6-значний код на пошту. Введи його, щоб підтвердити акаунт.", true);
        } else {
          await invoke("recover", { email });
          notify("Якщо ця адреса зареєстрована, на неї надійде лист із відновленням доступу.", true);
        }
      } finally { authForm.elements.password.value = ""; }
    });
  });
  $("logout").addEventListener("click", () => operation("logout", async () => {
    let revoked = true;
    try { await invoke("logout"); }
    catch { revoked = false; }
    finally {
      // Backend always clears its local session first, even if remote revoke fails.
      state.account = null;
      state.subscription = null;
      authForm.reset();
      setMode("login");
    }
    notify(revoked ? "Ти вийшов з акаунта." : "Локальний вихід виконано. Серверне завершення сесії не підтверджено через помилку з’єднання.", revoked);
  }));
  $("refresh-subscription").addEventListener("click", () => operation("subscription", async () => {
    state.subscription = null;
    render();
    state.account = await invoke("refresh_session");
    await finishAuth();
    notify(entitled() ? "Підписка активна. Доступ оновлено." : "Перевірку завершено. Активну підписку не знайдено.", entitled());
  }));
  async function init() {
    state.bridge = Boolean(window.__TAURI__?.core?.invoke && window.__TAURI__?.event?.listen);
    setMode("login");
    render();
    if (!state.bridge) {
      state.busy = null;
      notify("Відкрий Lunarix як застосунок. У браузері встановлення, вхід і запуск недоступні.");
      text("progress-message", "Очікуємо на з’єднання із застосунком.");
      render();
      return;
    }
    // Listeners are ready before commands can emit the first progress/log event.
    const listeners = await Promise.allSettled([
      window.__TAURI__.event.listen("launcher-progress", ({ payload }) => {
        updateProgress(payload);
        for (const extension of extensions) extension.progress?.(payload);
      }),
      window.__TAURI__.event.listen("launcher-log", ({ payload }) => { if (typeof payload === "string") log(payload); }),
      window.__TAURI__.event.listen("game-state", ({ payload }) => {
        if (payload && typeof payload.running === "boolean") {
          state.running = payload.running;
          if (!state.running) state.stopping = false;
          render();
        }
      })
    ]);
    for (const result of listeners) if (result.status === "fulfilled") state.unlisten.push(result.value);
    if (listeners.some((result) => result.status === "rejected")) {
      state.bridge = false;
      state.busy = null;
      notify("Не вдалося підключити події лаунчера. Перезапусти застосунок.");
      render();
      return;
    }
    const results = await Promise.allSettled([
      step("Налаштування", invoke("get_settings").then(fillSettings)),
      step("Стан клієнта", readClient()),
      step("Дані оновлень", invoke("fetch_manifest").then((manifest) => { state.manifest = manifest; })),
      step("Акаунт і підписка", invoke("restore_session").then(async (account) => { state.account = account; await subscription(); }))
    ]);
    // The concurrent first settings read may precede restore_session's write.
    // Re-read only after the entire startup batch has settled.
    try { await syncAuthSettings(); }
    catch (error) { results.push({ status: "rejected", reason: { step: "Нікнейм акаунта", error } }); }
    const failures = results.filter((result) => result.status === "rejected");
    // Log every failed step; show the first one in the alert with its step name.
    const messages = failures.map((result) => stepFailure(result.reason));
    if (messages.length) notify(messages[0]);
    // A launch cannot safely proceed without loaded settings.
    if (!state.settings) { state.clientKnown = false; notify("Не вдалося прочитати налаштування. Заповни й збережи їх або перезапусти лаунчер."); }
    state.busy = null;
    text("progress-message", failures.length ? "Деякі дані недоступні. Спробуй оновити стан." : "Лаунчер готовий. Обери наступну дію.");
    log("Lunarix готовий до роботи.");
    render();
    // Patch check right away so the play row shows «Оновити» when it applies.
    await readClientUpdate();
    render();
  }
  window.addEventListener("beforeunload", () => { for (const unlisten of state.unlisten) unlisten(); });
  init().catch(() => { state.busy = null; state.bridge = false; notify("Не вдалося підготувати лаунчер. Перезапусти застосунок."); render(); });
})();
