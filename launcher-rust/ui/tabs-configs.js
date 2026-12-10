// Cloud configs (share codes) and Local client configs with the graphical /
// text editor — Python `_init_configs_view`, `_init_localcfg_view`,
// `core/local_configs.py: ConfigEditorWindow`.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const cloud = {};
  const local = {};

  // ── GLFW key names (client format) ──
  const GLFW = { 32: "Space", 39: "Apostrophe", 44: "Comma", 45: "Minus", 46: "Period", 47: "Slash", 59: "Semicolon", 61: "Equal",
    91: "LeftBracket", 92: "Backslash", 93: "RightBracket", 96: "GraveAccent", 256: "Escape", 257: "Enter", 258: "Tab", 259: "Backspace",
    260: "Insert", 261: "Delete", 262: "Right", 263: "Left", 264: "Down", 265: "Up", 266: "PageUp", 267: "PageDown", 268: "Home", 269: "End",
    280: "CapsLock", 281: "ScrollLock", 282: "NumLock", 283: "PrintScreen", 284: "Pause", 340: "LeftShift", 341: "LeftControl", 342: "LeftAlt",
    343: "LeftSuper", 344: "RightShift", 345: "RightControl", 346: "RightAlt", 347: "RightSuper", 348: "Menu", 161: "World1", 162: "World2",
    330: "KP_Decimal", 331: "KP_Divide", 332: "KP_Multiply", 333: "KP_Subtract", 334: "KP_Add", 335: "KP_Enter", 336: "KP_Equal" };
  for (let i = 0; i < 26; i++) GLFW[65 + i] = String.fromCharCode(65 + i);
  for (let i = 0; i < 10; i++) { GLFW[48 + i] = String(i); GLFW[320 + i] = `KP_${i}`; }
  for (let i = 0; i < 25; i++) GLFW[290 + i] = `F${i + 1}`;
  const MOUSE = ["LMB", "RMB", "MMB", "Mouse4", "Mouse5", "Mouse6", "Mouse7", "Mouse8"];
  const keyName = (code) => code === null || code === undefined || code === -1 ? "n/a"
    : Number.isInteger(code) && code >= 0 && code <= 7 ? MOUSE[code] : GLFW[code] || `Key ${code}`;
  const CODE = { Space: 32, Quote: 39, Comma: 44, Minus: 45, Period: 46, Slash: 47, Semicolon: 59, Equal: 61, BracketLeft: 91, Backslash: 92,
    BracketRight: 93, Backquote: 96, Escape: 256, Enter: 257, Tab: 258, Backspace: 259, Insert: 260, Delete: 261, ArrowRight: 262, ArrowLeft: 263,
    ArrowDown: 264, ArrowUp: 265, PageUp: 266, PageDown: 267, Home: 268, End: 269, CapsLock: 280, ScrollLock: 281, NumLock: 282, PrintScreen: 283,
    Pause: 284, NumpadDecimal: 330, NumpadDivide: 331, NumpadMultiply: 332, NumpadSubtract: 333, NumpadAdd: 334, NumpadEnter: 335, NumpadEqual: 336,
    ShiftLeft: 340, ControlLeft: 341, AltLeft: 342, MetaLeft: 343, ShiftRight: 344, ControlRight: 345, AltRight: 346, MetaRight: 347, ContextMenu: 348, IntlBackslash: 161 };
  const glfwFromEvent = (event) => {
    if (CODE[event.code] !== undefined) return CODE[event.code];
    let m = /^Key([A-Z])$/.exec(event.code); if (m) return m[1].charCodeAt(0);
    m = /^Digit(\d)$/.exec(event.code); if (m) return 48 + Number(m[1]);
    m = /^Numpad(\d)$/.exec(event.code); if (m) return 320 + Number(m[1]);
    m = /^F(\d+)$/.exec(event.code); if (m && Number(m[1]) <= 25) return 289 + Number(m[1]);
    return null;
  };
  const MOUSE_FROM_DOM = { 0: 0, 2: 1, 1: 2, 3: 3, 4: 4 };
  // Python `infer_kind`: JSON has no type tags; ints may be overridden.
  function inferKind(v) {
    if (typeof v === "boolean") return "bool";
    if (typeof v === "number") {
      if (Number.isInteger(v)) return v >= -1 && v <= 348 ? "bind" : (v < 0 || v > 0xffffff ? "color" : "number");
      return "number";
    }
    if (typeof v === "string") return "text";
    if (Array.isArray(v)) return "jsonlist";
    if (v && typeof v === "object") {
      const values = Object.values(v);
      if (values.length && values.every((x) => typeof x === "boolean")) return "multibool";
      const keys = Object.keys(v).sort().join(",");
      if (keys === "x,y" && typeof v.x === "number" && typeof v.y === "number") return "drag";
    }
    return "json";
  }
  const argbToHex = (v) => `#${((Number(v) >>> 0).toString(16).padStart(8, "0")).toUpperCase()}`;
  function hexToArgb(text) {
    const t = String(text).trim().replace(/^#/, "");
    if (!/^([0-9a-f]{6}|[0-9a-f]{8})$/i.test(t)) throw new Error("Колір у форматі #RRGGBB або #AARRGGBB");
    const v = t.length === 6 ? (0xff000000 | parseInt(t, 16)) >>> 0 : parseInt(t, 16);
    return v >= 0x80000000 ? v - 0x100000000 : v;
  }

  // ── Editor ──
  function openEditor(name) {
    const ed = { name, data: { modules: {} }, mode: "gui", dirty: false, expanded: new Set(), overrides: new Map() };
    const title = ui.el("h2", { text: `Конфіг: ${name}` });
    const body = ui.el("div", { class: "editor-body" });
    const text = ui.el("textarea", { class: "editor-text", spellcheck: "false", "aria-label": "JSON конфігу" });
    const dirty = () => { ed.dirty = true; title.textContent = `Конфіг: ${name} *`; };
    text.addEventListener("input", dirty);
    let capture = null;
    const stopCapture = () => { if (capture) { capture.chip.textContent = keyName(capture.current); capture = null; } };
    // Python `_start_capture`: click a chip, then press a key or a mouse
    // button on it; right click on an idle chip resets to n/a; Esc cancels.
    function chip(code, onCode) {
      const button = ui.el("button", { type: "button", class: "key-chip", text: keyName(code), title: "Натисни, потім клавішу або кнопку миші. Права кнопка — скинути." });
      let skipClick = false;
      button.addEventListener("click", () => {
        if (skipClick) { skipClick = false; return; }
        stopCapture();
        capture = { chip: button, current: code, set: (c) => { code = c; onCode(c); button.textContent = keyName(c); capture = null; } };
        button.textContent = "…";
      });
      button.addEventListener("mousedown", (event) => {
        if (capture?.chip !== button) return;
        event.preventDefault();
        if (MOUSE_FROM_DOM[event.button] !== undefined) { skipClick = event.button === 0; capture.set(MOUSE_FROM_DOM[event.button]); dirty(); }
      });
      button.addEventListener("contextmenu", (event) => {
        event.preventDefault();
        if (capture) return; // RMB during capture was recorded by mousedown
        code = -1; onCode(-1); button.textContent = "n/a"; dirty();
      });
      return button;
    }
    const onKey = (event) => {
      if (!capture) { if (event.key === "Escape" && !document.querySelector(".overlay .dialog-form")) close(); return; }
      event.preventDefault(); event.stopPropagation();
      if (event.code === "Escape") { stopCapture(); return; }
      const code = glfwFromEvent(event);
      if (code !== null) { capture.set(code); dirty(); }
    };
    const onMouse = (event) => { if (capture && event.target !== capture.chip) stopCapture(); };
    function row(parent, key, label, value, set) {
      const kind = ed.overrides.get(key) || inferKind(value);
      const holder = ui.el("div", { class: "setting-control" });
      if (kind === "bool") {
        const box = ui.el("input", { type: "checkbox", "aria-label": label });
        box.checked = value === true;
        box.addEventListener("change", () => { set(box.checked); dirty(); });
        holder.append(box);
      } else if (kind === "bind") {
        holder.append(chip(value, (c) => { set(c); dirty(); }));
      } else if (kind === "color") {
        const input = ui.el("input", { class: "path-input", value: argbToHex(value), "aria-label": label, maxlength: 9 });
        const swatch = ui.el("span", { class: "swatch" });
        const paint = (v) => { const h = argbToHex(v); swatch.style.background = `#${h.slice(3)}`; swatch.style.opacity = String(parseInt(h.slice(1, 3), 16) / 255); };
        paint(value);
        input.addEventListener("change", () => { try { const v = hexToArgb(input.value); set(v); paint(v); input.value = argbToHex(v); dirty(); } catch (e) { api.notify(e.message); input.value = argbToHex(value); } });
        holder.append(swatch, input);
      } else if (kind === "drag") {
        const pair = { x: Number(value?.x) || 0, y: Number(value?.y) || 0 };
        for (const axis of ["x", "y"]) {
          const input = ui.el("input", { type: "number", step: "any", "aria-label": `${label} ${axis}` });
          input.value = String(pair[axis]);
          input.addEventListener("change", () => { const n = Number(input.value); if (Number.isFinite(n)) { pair[axis] = n; set({ ...pair }); dirty(); } else input.value = String(pair[axis]); });
          holder.append(ui.el("span", { class: "muted small", text: axis }), input);
        }
      } else if (kind === "number") {
        const isInt = Number.isInteger(value);
        const input = ui.el("input", { type: "number", step: isInt ? "1" : "any", "aria-label": label });
        input.value = String(value);
        input.addEventListener("change", () => { const n = Number(input.value); if (Number.isFinite(n) && (!isInt || Number.isInteger(n))) { set(n); value = n; dirty(); } else input.value = String(value); });
        holder.append(input);
      } else if (kind === "multibool") {
        const current = { ...value };
        for (const sub of Object.keys(current).sort((a, b) => a.localeCompare(b))) {
          const box = ui.el("input", { type: "checkbox" });
          box.checked = current[sub] === true;
          box.addEventListener("change", () => { current[sub] = box.checked; set({ ...current }); dirty(); });
          holder.append(ui.el("label", { class: "check-label inline" }, box, ui.el("span", { text: sub })));
        }
      } else if (kind === "text") {
        const input = ui.el("input", { "aria-label": label });
        input.value = String(value ?? "");
        input.addEventListener("change", () => { set(input.value); dirty(); });
        holder.append(input);
      } else {
        const area = ui.el("textarea", { class: "json-cell", spellcheck: "false", "aria-label": label });
        area.value = JSON.stringify(value);
        area.addEventListener("change", () => {
          try { const v = JSON.parse(area.value); if (kind === "jsonlist" && !Array.isArray(v)) throw new Error("Очікується масив [...]"); set(v); value = v; dirty(); }
          catch (e) { api.notify(`Некоректний JSON: ${e.message}`); area.value = JSON.stringify(value); }
        });
        holder.append(area);
      }
      let typeSelect = null;
      if (typeof value === "number" && Number.isInteger(value)) {
        typeSelect = ui.el("select", { class: "type-select", "aria-label": `Тип ${label}` },
          ...[["", "Авто"], ["bind", "Клавіша"], ["number", "Число"], ["color", "Колір"]].map(([v, l]) => ui.el("option", { value: v, text: l })));
        typeSelect.value = ed.overrides.get(key) || "";
        typeSelect.addEventListener("change", () => { if (typeSelect.value) ed.overrides.set(key, typeSelect.value); else ed.overrides.delete(key); renderGui(); });
      }
      parent.append(ui.el("div", { class: "setting-row" }, ui.el("span", { class: "setting-label", text: label }), holder, typeSelect));
    }
    function renderGui() {
      ui.clear(body);
      if (!ed.data.modules || typeof ed.data.modules !== "object" || Array.isArray(ed.data.modules)) ed.data.modules = {};
      const modules = ed.data.modules;
      const names = Object.keys(modules).filter((n) => modules[n] && typeof modules[n] === "object").sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()));
      if (!names.length) body.append(ui.empty("У конфізі немає модулів."));
      for (const modName of names) {
        const mod = modules[modName];
        const toggle = ui.el("input", { type: "checkbox", class: "switch", "aria-label": `Увімкнути ${modName}` });
        toggle.checked = mod.enabled === true;
        toggle.addEventListener("change", () => { mod.enabled = toggle.checked; dirty(); });
        const open = ed.expanded.has(modName);
        const arrow = ui.el("button", { type: "button", class: "button quiet compact", "aria-expanded": String(open), text: open ? "▾ Налаштування" : "▸ Налаштування",
          onclick: () => { if (ed.expanded.has(modName)) ed.expanded.delete(modName); else ed.expanded.add(modName); renderGui(); } });
        const card = ui.el("article", { class: "module-card" }, ui.el("div", { class: "module-head" }, toggle, ui.el("strong", { class: "grow", text: modName }),
          chip(Number.isInteger(mod.key) ? mod.key : -1, (c) => { mod.key = c; }), arrow));
        if (open) {
          const panel = ui.el("div", { class: "module-panel" });
          const settings = mod.settings && typeof mod.settings === "object" && !Array.isArray(mod.settings) ? mod.settings : null;
          if (!settings || !Object.keys(settings).length) panel.append(ui.empty("Немає налаштувань"));
          else for (const s of Object.keys(settings).sort((a, b) => a.toLowerCase().localeCompare(b.toLowerCase()))) row(panel, `${modName}\u0000${s}`, s, settings[s], (v) => { settings[s] = v; });
          card.append(panel);
        }
        body.append(card);
      }
      const extra = Object.keys(ed.data).filter((k) => k !== "modules");
      if (extra.length) {
        body.append(ui.el("h2", { class: "list-heading", text: "Параметри" }));
        const panel = ui.el("div", { class: "module-panel" });
        for (const k of extra) row(panel, `@${k}`, k, ed.data[k], (v) => { ed.data[k] = v; });
        body.append(panel);
      }
    }
    function show() {
      if (ed.mode === "text") { ui.clear(body).append(text); text.value = JSON.stringify(ed.data, null, 2); }
      else renderGui();
    }
    const segments = ui.segments([["gui", "Графічний"], ["text", "Текст"]], (mode) => {
      if (mode === "gui" && ed.mode === "text") {
        try { const v = text.value.trim() ? JSON.parse(text.value) : { modules: {} }; if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("корінь має бути об'єктом {}"); ed.data = v; }
        catch (e) { api.notify(`Виправте JSON у текстовому режимі перед перемиканням: ${e.message}`); segments.select("text"); return; }
      }
      ed.mode = mode;
      show();
    });
    async function load() {
      try { ed.data = await api.invoke("local_config_read", { name }); }
      catch (error) { ed.data = { modules: {} }; api.notify(`Не вдалося прочитати конфіг JSON: ${ui.message(api, error)} Відкрито порожній документ.`); }
      ed.dirty = false; title.textContent = `Конфіг: ${name}`; show();
    }
    async function save() {
      if (ed.mode === "text") {
        try { const v = text.value.trim() ? JSON.parse(text.value) : { modules: {} }; if (!v || typeof v !== "object" || Array.isArray(v)) throw new Error("Корінь конфігу має бути об'єктом {}"); ed.data = v; }
        catch (e) { api.notify(`Некоректний JSON: ${e.message}`); return false; }
      }
      try { await api.invoke("local_config_write", { name, data: ed.data }); }
      catch (error) { api.notify(ui.message(api, error)); return false; }
      ed.dirty = false; title.textContent = `Конфіг: ${name}`;
      api.notify(`Конфіг «${name}» збережено.`, true);
      loadLocal();
      return true;
    }
    async function close() {
      if (ed.dirty) {
        const answer = await ui.dialog({ title: "Незбережені зміни", description: "Зберегти зміни перед закриттям?", submit: "Зберегти" });
        if (answer !== null && !(await save())) return;
        if (answer === null && !(await ui.confirm("Закрити без збереження?", "Зміни буде втрачено.", "Закрити"))) return;
      }
      document.removeEventListener("keydown", onKey, true);
      document.removeEventListener("mousedown", onMouse, true);
      overlay.remove();
    }
    const panel = ui.el("div", { class: "dialog editor", role: "dialog", "aria-modal": "true", "aria-label": `Редактор конфігу ${name}` },
      ui.el("div", { class: "editor-head" }, title, segments,
        ui.el("div", { class: "row-actions" },
          ui.button("Перечитати", async () => { if (!ed.dirty || await ui.confirm("Перечитати", "Є незбережені зміни. Перечитати файл з диска і втратити їх?", "Перечитати")) load(); }, "button quiet compact"),
          ui.button("Зберегти", save, "button primary compact"), ui.button("Закрити", close, "button compact"))),
      ui.el("p", { class: "muted small", text: "ЛКМ на модулі — перемикач, клавішу — натисни чип і клавішу/кнопку миші, права кнопка на чипі — скинути." }),
      body);
    const overlay = ui.el("div", { class: "overlay" }, panel);
    document.addEventListener("keydown", onKey, true);
    document.addEventListener("mousedown", onMouse, true);
    document.body.append(overlay);
    segments.select("gui");
    load();
  }

  // ── Local configs tab ──
  async function loadLocal() {
    try {
      const view = await api.invoke("local_configs_list");
      local.dir.textContent = view.dir || "";
      local.names = (view.configs || []).map((c) => c.name);
      ui.clear(local.list);
      if (!view.configs?.length) local.list.append(ui.empty("Конфігів не знайдено. Натисніть «Створити конфіг» або створіть їх у грі через .cfg save."));
      for (const c of view.configs || []) {
        local.list.append(ui.card(ui.el("div", { class: "grow" }, ui.el("strong", { text: c.name }),
          ui.el("p", { class: "muted small", text: `${(c.size / 1024).toFixed(1)} KB · змінено ${ui.date(c.modified)}` })),
          ui.el("div", { class: "row-actions" },
            ui.button("Редагувати", () => openEditor(c.name), "button primary compact"),
            ui.button("Перейменувати", () => renameLocal(c.name)),
            ui.button("Опублікувати", () => publish(c.name)),
            ui.button("Видалити", () => deleteLocal(c.name), "button quiet compact"))));
      }
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  async function createLocal() {
    const v = await ui.dialog({ title: "Створити конфіг", submit: "Створити", fields: [{ name: "name", label: "Назва конфігу", required: true, maxlength: 64 }] });
    if (!v) return;
    try { const name = await api.invoke("local_config_create", { name: v.name }); await loadLocal(); openEditor(name); }
    catch (error) { api.notify(ui.message(api, error)); }
  }
  async function renameLocal(old) {
    const v = await ui.dialog({ title: "Перейменувати конфіг", submit: "Перейменувати", fields: [{ name: "name", label: "Нова назва", value: old, required: true, maxlength: 64 }] });
    if (!v || v.name.trim() === old) return;
    api.invoke("local_config_rename", { old, new: v.name }).then(loadLocal).catch(ui.fail(api));
  }
  async function deleteLocal(name) {
    if (!(await ui.confirm("Видалити конфіг", `Видалити конфіг «${name}»? Цю дію не можна скасувати.`, "Видалити"))) return;
    api.invoke("local_config_delete", { name }).then(loadLocal).catch(ui.fail(api));
  }
  function mountLocal() {
    const page = ui.page("localcfg", "Файли конфігів клієнта", "Локальні конфіги",
      ui.button("Папка", () => api.invoke("open_client_config_folder").catch(ui.fail(api)), "button quiet compact"),
      ui.button("↻ Оновити", loadLocal, "button quiet compact"),
      ui.button("+ Створити конфіг", createLocal, "button primary compact"));
    local.dir = ui.el("code", { class: "path-line" });
    local.list = ui.el("div", { class: "item-list" });
    page.append(local.dir, local.list);
  }

  // ── Cloud configs tab ──
  async function copy(textValue) {
    try { await navigator.clipboard.writeText(textValue); }
    catch {
      const area = ui.el("textarea", { class: "visually-hidden" });
      area.value = textValue; document.body.append(area); area.select();
      try { document.execCommand("copy"); } finally { area.remove(); }
    }
    api.notify(`Код ${textValue} скопійовано в буфер обміну!`, true);
  }
  async function install(cfg) {
    try {
      const path = await api.invoke("cloud_config_install", { id: cfg.id, name: cfg.name, content: cfg.content, downloads: Number(cfg.downloads) || 0 });
      api.notify(`Конфіг «${cfg.name}» завантажено в клієнт: ${path}`, true);
      if (local.list) loadLocal();
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  async function exportFile(cfg) {
    try { const path = await api.invoke("cloud_config_export", { name: cfg.name, content: cfg.content }); if (path) api.notify(`Файл конфігу збережено у UTF-8: ${path}`, true); }
    catch (error) { api.notify(ui.message(api, error)); }
  }
  async function loadCloud() {
    if (!api.state.account) return;
    ui.clear(cloud.list).append(ui.empty("Завантаження хмарних конфігів…"));
    try {
      const view = await api.invoke("cloud_configs");
      ui.clear(cloud.list);
      if (!view.configs?.length) cloud.list.append(ui.empty("Хмарні конфіги відсутні."));
      for (const cfg of view.configs || []) {
        const mine = String(cfg.author).toLowerCase() === String(view.me).toLowerCase();
        cloud.list.append(ui.card(ui.el("span", { class: "code-badge", text: cfg.id }),
          ui.el("div", { class: "grow" }, ui.el("strong", { text: cfg.name }),
            ui.el("p", { class: "muted small", text: `Автор: ${cfg.author}${mine ? " (Ваш конфіг)" : ""} · ⬇ ${ui.formatCount(cfg.downloads)} завантажень` }),
            cfg.description ? ui.el("p", { class: "small", text: cfg.description }) : null),
          ui.el("div", { class: "row-actions" },
            ui.button("Скопіювати код", () => copy(cfg.id)),
            ui.button("Завантажити в клієнт", () => install(cfg), "button primary compact"),
            ui.button("Скачати як файл", () => exportFile(cfg), "button quiet compact"))));
      }
    } catch (error) { ui.clear(cloud.list).append(ui.empty("Не вдалося завантажити хмарні конфіги.")); api.notify(ui.message(api, error)); }
  }
  async function findByCode() {
    const code = cloud.code.value.trim().toUpperCase();
    if (!code) { api.notify("Введіть 6-значний код конфігу!"); return; }
    try {
      const cfg = await api.invoke("cloud_config_by_code", { code });
      if (await ui.confirm(`Конфіг [${cfg.id}]`, `Назва: ${cfg.name}\nАвтор: ${cfg.author}\nОпис: ${cfg.description || "Без опису"}\n\nВстановити цей конфіг у клієнт?`, "Встановити", false)) install(cfg);
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  async function publish(preset) {
    if (!api.state.account) { api.notify("Увійди в акаунт, щоб публікувати конфіги."); api.tab("account"); return; }
    let name = preset;
    if (!name) {
      const view = await api.invoke("local_configs_list").catch(() => ({ configs: [] }));
      if (!view.configs?.length) { api.notify("Немає локальних конфігів для публікації. Створи конфіг у вкладці «Локальні конфіги»."); return; }
      const v = await ui.dialog({ title: "Опублікувати конфіг", description: `Доступні: ${view.configs.map((c) => c.name).join(", ")}`, submit: "Опублікувати",
        fields: [{ name: "name", label: "Назва локального конфігу", value: view.configs[0].name, required: true, maxlength: 64 }, { name: "description", label: "Опис (необовʼязково)", maxlength: 200 }] });
      if (!v) return;
      name = v.name.trim();
      return doPublish(name, v.description);
    }
    const v = await ui.dialog({ title: `Опублікувати «${name}»`, submit: "Опублікувати", fields: [{ name: "description", label: "Опис (необовʼязково)", maxlength: 200 }] });
    if (v) doPublish(name, v.description);
  }
  async function doPublish(name, description) {
    try {
      const code = await api.invoke("cloud_config_publish", { name, description: description || "" });
      api.notify(`Конфіг опубліковано! Код для спільного доступу: ${code}`, true);
      loadCloud();
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  function mountCloud() {
    const page = ui.page("configs", "Обмін через 6-значні коди", "Хмарні конфіги", ui.button("☁ Опублікувати", () => publish(), "button primary compact"));
    cloud.signin = ui.el("section", { class: "settings-section", hidden: true }, ui.el("h2", { text: "Потрібен вхід в акаунт" }),
      ui.el("p", { class: "muted", text: "Хмарні конфіги доступні після входу." }), ui.button("Перейти до акаунта", () => api.tab("account")));
    cloud.code = ui.el("input", { placeholder: "Код конфігу (6 симв.)", maxlength: 16, autocomplete: "off", "aria-label": "Код конфігу" });
    cloud.code.addEventListener("keydown", (e) => { if (e.key === "Enter") findByCode(); });
    cloud.list = ui.el("div", { class: "item-list" });
    cloud.body = ui.el("div", {}, ui.el("div", { class: "toolbar" }, cloud.code, ui.button("Знайти", findByCode, "button primary compact"), ui.button("↻ Оновити", loadCloud, "button quiet compact")), cloud.list);
    page.append(cloud.signin, cloud.body);
  }
  (window.LunarixExtensions ||= []).push({
    tabs: [{ id: "configs", label: "Хмарні конфіги" }, { id: "localcfg", label: "Локальні конфіги" }],
    mount(context) { api = context; mountCloud(); mountLocal(); },
    async enter(id) {
      if (!api.state.bridge) return;
      if (id === "configs" && !cloud.loaded && api.state.account) { cloud.loaded = true; await loadCloud(); }
      if (id === "localcfg") await loadLocal();
    },
    render() {
      if (!api) return;
      cloud.signin.hidden = Boolean(api.state.account);
      cloud.body.hidden = !api.state.account;
      if (!api.state.account) cloud.loaded = false;
    }
  });
  window.LunarixConfigKeys = { keyName, glfwFromEvent, inferKind, argbToHex, hexToArgb }; // for offline UI checks
})();
