// Mods and Resource packs — Python `_init_mods_view` / `_init_resourcepacks_view`
// with Modrinth, CurseForge and the community catalogue.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  let sources = { curseforge: false };
  const views = {};
  function catalogPane(kind, source) {
    const pane = { kind, source, page: 0, pages: 1, loaded: false };
    pane.query = ui.el("input", { placeholder: source === "modrinth" ? (kind === "mod" ? "Пошук моду на Modrinth (iris, lithium, appleskin)…" : "Пошук ресурспаків на Modrinth…") : `Пошук ${kind === "mod" ? "модів" : "ресурспаків"} на CurseForge…`, maxlength: 100, "aria-label": "Пошук" });
    pane.list = ui.el("div", { class: "item-list" });
    pane.pager = ui.pager((d) => { pane.page = Math.max(0, pane.page + d); load(pane); });
    const search = () => { pane.page = 0; load(pane); };
    pane.query.addEventListener("keydown", (e) => { if (e.key === "Enter") search(); });
    pane.node = ui.el("div", {}, ui.el("div", { class: "toolbar" }, pane.query, ui.button("Шукати", search, "button primary compact")), pane.list, pane.pager);
    return pane;
  }
  async function load(pane) {
    pane.loaded = true;
    ui.clear(pane.list).append(ui.empty("Завантаження…"));
    try {
      const page = await api.invoke("catalog_search", { source: pane.source, kind: pane.kind, query: pane.query.value, page: pane.page });
      pane.pages = page.pages;
      pane.pager.update(pane.page, page.pages);
      ui.clear(pane.list);
      if (!page.hits.length) pane.list.append(ui.empty("Нічого не знайдено"));
      for (const hit of page.hits) {
        pane.list.append(ui.card(ui.icon(api, hit.icon_url, 40), ui.el("div", { class: "grow" },
          ui.el("strong", { text: hit.title }),
          ui.el("p", { class: "muted small", text: `⬇ ${ui.formatCount(hit.downloads)} завантажень${hit.author ? ` · ${hit.author}` : ""}` }),
          hit.description ? ui.el("p", { class: "small clamp", text: hit.description }) : null),
          ui.el("div", { class: "row-actions" }, ui.button("Встановити", () => install(pane, hit), "button primary compact"))));
      }
    } catch (error) {
      ui.clear(pane.list).append(ui.empty("Каталог недоступний. Спробуй пізніше."));
      api.notify(ui.message(api, error));
    }
  }
  async function runInstall(statusNode, label, work, after) {
    if (api.locked()) { api.notify("Дочекайся завершення поточної дії."); return; }
    await api.operation("content", async () => {
      statusNode.textContent = `Завантаження ${label}…`;
      api.log(`[*] Завантаження «${label}»…`);
      try {
        const name = await work();
        statusNode.textContent = `Встановлено: ${name}`;
        api.log(`[✓] Встановлено: ${name}`);
        api.notify(`«${name}» успішно встановлено!`, true);
        after?.();
      } catch (error) {
        statusNode.textContent = "Встановлення не завершено.";
        api.log(`[-] Помилка встановлення ${label}`);
        api.notify(ui.message(api, error));
      }
    });
  }
  function install(pane, hit) {
    const view = pane.kind === "mod" ? views.mods : views.rps;
    runInstall(view.status, hit.title, () => api.invoke("catalog_install", { source: pane.source, kind: pane.kind, id: hit.id }), () => view.refreshInstalled());
  }
  function installedPane(kind, folder) {
    const pane = { list: ui.el("div", { class: "item-list" }) };
    pane.refresh = async () => {
      try {
        const files = await api.invoke("installed_content", { kind });
        ui.clear(pane.list);
        if (!files.length) pane.list.append(ui.empty(kind === "mod" ? "Папка mods/ порожня" : "Папка resourcepacks/ порожня"));
        for (const f of files) pane.list.append(ui.card(ui.el("strong", { class: "grow mono", text: f.name }), ui.el("span", { class: "muted small", text: ui.formatBytes(f.size) })));
      } catch { ui.clear(pane.list).append(ui.empty("Не вдалося прочитати папку гри.")); }
    };
    pane.node = ui.el("div", {}, ui.el("div", { class: "toolbar" }, ui.el("code", { text: `${folder}/` }),
      ui.el("div", { class: "toolbar-end" }, ui.button(`Папка ${folder}`, () => api.invoke("open_content_folder", { folder }).catch(ui.fail(api)), "button quiet compact"),
        ui.button("↻ Оновити", () => pane.refresh(), "button quiet compact"))), pane.list);
    return pane;
  }
  function tabbed(view, panes) {
    const holder = ui.el("div");
    view.segments = ui.segments(panes, (id) => {
      ui.clear(holder).append(view.panes[id].node);
      view.current = id;
      const pane = view.panes[id];
      if (pane.refresh) pane.refresh();
      else if (pane.loadOnce) pane.loadOnce();
      else if (!pane.loaded) load(pane);
    });
    return ui.el("div", { class: "tabbed" }, view.segments, holder);
  }
  function mountMods() {
    const view = (views.mods = { panes: {} });
    const page = ui.page("mods", "Fabric 1.21.11", "Моди");
    view.status = ui.el("p", { class: "muted small content-status", role: "status" });
    view.locked = ui.el("section", { class: "settings-section locked-card" }, ui.el("h2", { text: "Вкладка модів заблокована" }),
      ui.el("p", { class: "muted", text: "Спочатку завантажте клієнт гри на головній сторінці. Після цього відкриється керування модами та каталоги Modrinth і CurseForge!" }),
      ui.button("Перейти до завантаження", () => api.tab("home"), "button primary"));
    view.panes.installed = installedPane("mod", "mods");
    view.panes.modrinth = catalogPane("mod", "modrinth");
    view.panes.curseforge = catalogPane("mod", "curseforge");
    view.refreshInstalled = () => { if (view.current === "installed") view.panes.installed.refresh(); };
    view.body = ui.el("div", {}, tabbed(view, [["installed", "Встановлені"], ["modrinth", "Modrinth каталог"], ["curseforge", "CurseForge"]]), view.status);
    page.append(view.locked, view.body);
  }
  function mountRps() {
    const view = (views.rps = { panes: {} });
    const page = ui.page("resourcepacks", "Каталог ресурспаків Lunarix", "Ресурспаки",
      ui.button("Папка resourcepacks", () => api.invoke("open_content_folder", { folder: "resourcepacks" }).catch(ui.fail(api)), "button quiet compact"),
      ui.button("☁ Залити свій ресурспак", publishPack, "button primary compact"));
    view.status = ui.el("p", { class: "muted small content-status", role: "status" });
    const community = { list: ui.el("div", { class: "item-list" }), packs: [] };
    community.search = ui.el("input", { placeholder: "Пошук серед завантажених гравцями…", "aria-label": "Пошук ресурспаків спільноти" });
    community.search.addEventListener("input", () => renderCommunity(community));
    community.load = async () => {
      if (!api.state.account) { ui.clear(community.list).append(ui.empty("Увійди в акаунт, щоб бачити ресурспаки спільноти.")); return; }
      community.loaded = true;
      ui.clear(community.list).append(ui.empty("Завантаження ресурспаків спільноти…"));
      try { const data = await api.invoke("community_packs"); community.packs = data.packs || []; community.me = data.me; renderCommunity(community); }
      catch (error) { ui.clear(community.list).append(ui.empty("Не вдалося завантажити каталог спільноти.")); api.notify(ui.message(api, error)); }
    };
    community.loadOnce = () => { if (!community.loaded) community.load(); };
    community.node = ui.el("div", {}, ui.el("div", { class: "toolbar" }, community.search, ui.button("↻ Оновити", community.load, "button quiet compact")), community.list);
    view.community = community;
    view.panes.community = community;
    view.panes.modrinth = catalogPane("resourcepack", "modrinth");
    view.panes.curseforge = catalogPane("resourcepack", "curseforge");
    view.panes.installed = installedPane("resourcepack", "resourcepacks");
    view.refreshInstalled = () => { if (view.current === "installed") view.panes.installed.refresh(); };
    view.body = ui.el("div", {}, tabbed(view, [["community", "Спільнота (хмарні)"], ["modrinth", "Modrinth"], ["curseforge", "CurseForge"], ["installed", "Встановлені"]]), view.status);
    page.append(view.body);
  }
  function renderCommunity(c) {
    ui.clear(c.list);
    const q = c.search.value.trim().toLowerCase();
    const packs = c.packs.filter((p) => !q || `${p.name} ${p.author} ${p.description}`.toLowerCase().includes(q));
    if (!packs.length) c.list.append(ui.empty(q ? "Нічого не знайдено." : "Ще ніхто не опублікував ресурспак. Будь першим!"));
    for (const p of packs) {
      const mine = String(p.author).toLowerCase() === String(c.me || "").toLowerCase();
      c.list.append(ui.card(ui.el("span", { class: "head icon", "aria-hidden": "true", text: "🎨" }), ui.el("div", { class: "grow" },
        ui.el("strong", { text: p.name }), ui.el("p", { class: "muted small", text: `Автор: ${p.author}${mine ? " (Ваш)" : ""} · ⬇ ${ui.formatCount(p.downloads)}` }),
        p.description ? ui.el("p", { class: "small", text: p.description }) : null),
        ui.el("div", { class: "row-actions" }, ui.button("Встановити в клієнт", () => runInstall(views.rps.status, p.name,
          () => api.invoke("community_pack_install", { id: p.id }), () => { views.rps.refreshInstalled(); c.load(); }), "button primary compact"))));
    }
  }
  async function publishPack() {
    if (!api.state.account) { api.notify("Увійди в акаунт, щоб публікувати ресурспаки."); api.tab("account"); return; }
    const v = await ui.dialog({ title: "Опублікувати ресурспак", description: "Поділіться власним текстурпаком чи ресурспаком з усіма гравцями", submit: "☁ Опублікувати для всіх",
      fields: [{ name: "name", label: "Назва ресурспаку", placeholder: "Наприклад: Faithful PvP 64x", required: true, maxlength: 64 },
        { name: "url", label: "Пряме HTTPS-посилання на .zip файл (Dropbox, GitHub тощо)", placeholder: "https://…/pack.zip", type: "url", required: true, maxlength: 500 },
        { name: "description", label: "Опис / особливості", placeholder: "Короткий опис або роздільна здатність…", maxlength: 200 }] });
    if (!v) return;
    try {
      const id = await api.invoke("community_pack_publish", v);
      api.notify(`Ресурспак опубліковано (${id})!`, true);
      views.rps.segments.select("community");
      views.rps.community.load();
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  (window.LunarixExtensions ||= []).push({
    tabs: [{ id: "resourcepacks", label: "Ресурспаки" }, { id: "mods", label: "Моди" }],
    mount(context) {
      api = context;
      mountMods();
      mountRps();
      ui.listenContent((payload) => {
        if (api.state.busy !== "content" || !payload) return;
        const status = api.state.tab === "resourcepacks" ? views.rps.status : views.mods.status;
        status.textContent = `Завантаження ${String(payload.name || "")}: ${Math.round(Number(payload.percent) || 0)}%`;
      });
    },
    async enter(id) {
      if (!api.state.bridge || (id !== "mods" && id !== "resourcepacks")) return;
      if (!views.sourcesLoaded) {
        views.sourcesLoaded = true;
        sources = await api.invoke("catalog_sources").catch(() => sources);
        for (const view of [views.mods, views.rps]) {
          const cf = view.segments.querySelector('[data-id="curseforge"]');
          cf.hidden = !sources.curseforge;
        }
        views.mods.segments.select("installed");
        views.rps.segments.select("community");
      } else if (id === "mods" && views.mods.current === "installed") views.mods.panes.installed.refresh();
    },
    render() {
      if (!api) return;
      const installed = api.state.clientKnown && api.state.client?.installed === true;
      views.mods.locked.hidden = installed;
      views.mods.body.hidden = !installed;
      if (!api.state.account) views.rps.community.loaded = false;
    }
  });
})();
