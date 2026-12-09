(() => {
  "use strict";
  let api;
  const $ = (id) => document.getElementById(id);
  const extension = {
    tabs: [{ id: "download", label: "Завантаження" }, { id: "changelog", label: "Історія оновлень" }],
    mount(context) {
      api = context;
      const page = document.createElement("section");
      page.id = "page-download";
      page.className = "page";
      page.hidden = true;
      page.innerHTML = `
        <div class="page-heading"><div><p class="eyebrow">Lunarix для твого Minecraft · 1.21.11</p><h1>Завантаження</h1></div></div>
        <div class="download-access settings-section"><h2>Потрібна активна підписка</h2><p class="muted">Увійди та перевір доступ у вкладці «Акаунт».</p><button class="button" type="button" id="download-account">Перейти до акаунта</button></div>
        <section class="settings-section"><h2>Папка Minecraft</h2><label for="standalone-dir">Встановити окремий Lunarix JAR у наявну гру</label><div class="input-actions"><input id="standalone-dir" class="path-input" placeholder="Повний шлях до .minecraft" data-lock><button class="button" id="standalone-browse" data-lock>Обрати папку…</button></div><p class="field-help">Це не повне встановлення Minecraft. Для повної збірки скористайся «Головна».</p></section>
        <div class="download-variants">
          <section class="settings-section"><h2>LABYMOD</h2><p class="muted">Для Minecraft із LabyMod Neo.</p><code>labymod-neo/fabric/1.21.11/mods</code><button class="button primary" id="download-laby" data-lock>Завантажити для LabyMod</button></section>
          <section class="settings-section"><h2>FABRIC</h2><p class="muted">Звичайна версія Lunarix Client.</p><code>mods/</code><button class="button primary" id="download-fabric" data-lock>Завантажити звичайну версію</button></section>
        </div>
        <section class="settings-section"><p id="standalone-status" role="status">Готово до завантаження</p><progress id="standalone-progress" max="100" value="0"></progress><button class="text-button danger" id="standalone-cancel" hidden>Скасувати</button></section>`;
      document.querySelector(".workspace").append(page);
      const history = document.createElement("section");
      history.id = "page-changelog";
      history.className = "page";
      history.hidden = true;
      history.innerHTML = `<div class="page-heading"><div><p class="eyebrow">Lunarix Launcher 2.3</p><h1>Історія оновлень</h1></div></div><p class="muted history-context">Архів із Python-лаунчера. Старі записи описують можливості відповідної версії, а не чинні правила акаунта.</p><div id="changelog-list"></div>`;
      document.querySelector(".workspace").append(history);
      $("download-account").addEventListener("click", () => api.tab("account"));
      $("standalone-browse").addEventListener("click", () => api.operation("folder", async () => {
        const path = await api.invoke("pick_path", { kind: "folder", initial: $("standalone-dir").value });
        if (path) $("standalone-dir").value = path;
      }));
      $("download-laby").addEventListener("click", () => download(true));
      $("download-fabric").addEventListener("click", () => download(false));
      $("standalone-cancel").addEventListener("click", () => api.invoke("cancel").catch(() => api.notify("Не вдалося скасувати завантаження.")));
    },
    async enter(id) {
      if (id === "download" && !$("standalone-dir").value && api.state.bridge) {
        try { $("standalone-dir").value = (await api.invoke("default_paths")).minecraft; }
        catch { api.notify("Введи повний шлях до Minecraft вручну."); }
      }
      if (id === "changelog" && !$("changelog-list").children.length && api.state.bridge) {
        try {
          const entries = await api.invoke("changelog");
          for (const entry of entries) {
            const card = document.createElement("article");
            card.className = "settings-section history-entry";
            const heading = document.createElement("h2");
            heading.textContent = `${entry.ver} · ${entry.date}`;
            const tag = document.createElement("p");
            tag.className = "muted";
            tag.textContent = entry.tag;
            const list = document.createElement("ul");
            for (const item of entry.items) {
              const row = document.createElement("li");
              row.textContent = item;
              list.append(row);
            }
            card.append(heading, tag, list);
            $("changelog-list").append(card);
          }
        } catch { api.notify("Не вдалося прочитати історію оновлень."); }
      }
    },
    render() {
      if (!api) return;
      const allowed = api.state.account && api.state.subscription?.active === true;
      $("page-download").querySelector(".download-access").hidden = Boolean(allowed);
      for (const id of ["download-laby", "download-fabric"]) {
        $(id).disabled = !allowed || !api.state.bridge || Boolean(api.state.busy) || api.state.running;
      }
    },
    progress(payload) {
      if (api?.state.busy !== "standalone") return;
      $("standalone-status").textContent = payload.message || "Завантаження…";
      $("standalone-progress").value = Number(payload.percent) || 0;
    }
  };
  async function download(laby) {
    const path = $("standalone-dir").value.trim();
    if (!path) { api.notify("Вкажи повний шлях до папки Minecraft."); return; }
    await api.operation("standalone", async () => {
      $("standalone-cancel").hidden = false;
      $("standalone-status").textContent = "Перевіряємо підписку та завантажуємо JAR…";
      $("standalone-progress").value = 0;
      try {
        const destination = await api.invoke("download_standalone", { minecraftDir: path, laby });
        $("standalone-status").textContent = `Встановлено в ${destination}`;
        $("standalone-progress").value = 100;
        api.notify("Lunarix JAR встановлено. Гра не запускалась.", true);
      } catch (error) {
        $("standalone-status").textContent = "Завантаження не завершено. Справні попередні файли збережено.";
        throw error;
      } finally { $("standalone-cancel").hidden = true; }
    });
  }
  (window.LunarixExtensions ||= []).push(extension);
})();
