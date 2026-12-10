// Profile (display name, avatar, cosmetics) and Alt manager — Python
// `_init_profile_view` / `_init_alts_view`.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const refs = {};
  async function loadProfile() {
    const view = await api.invoke("get_profile");
    refs.name.value = view.display_name || "";
    refs.share.checked = view.share_cosmetics !== false;
    refs.see.checked = view.see_other_cosmetics !== false;
    refs.account.textContent = `Акаунт (нікнейм, не редагується): ${view.account || view.username || "—"}`;
    showAvatar(view.avatar, view.display_name);
  }
  function showAvatar(url, name) {
    ui.clear(refs.avatar);
    if (typeof url === "string" && url.startsWith("data:image/png;base64,")) refs.avatar.append(ui.el("img", { src: url, alt: "Аватар", width: 96, height: 96 }));
    else refs.avatar.textContent = String(name || "L").charAt(0).toUpperCase();
    refs.remove.disabled = !url;
  }
  // Python crops to a centred square and resizes to 256×256 PNG.
  function toPng(file) {
    return new Promise((resolve, reject) => {
      if (!file || !/^image\//.test(file.type) || file.size > 20 * 1024 * 1024) { reject(new Error("Оберіть зображення до 20 МБ.")); return; }
      // data: URL (not blob:) so the strict img-src CSP stays unchanged.
      const reader = new FileReader();
      reader.onerror = () => reject(new Error("Не вдалося відкрити зображення."));
      reader.onload = () => {
        const img = new Image();
        img.onload = () => {
          const side = Math.min(img.naturalWidth, img.naturalHeight);
          const canvas = document.createElement("canvas");
          canvas.width = canvas.height = 256;
          const ctx = canvas.getContext("2d");
          ctx.imageSmoothingQuality = "high";
          ctx.drawImage(img, (img.naturalWidth - side) / 2, (img.naturalHeight - side) / 2, side, side, 0, 0, 256, 256);
          resolve(canvas.toDataURL("image/png"));
        };
        img.onerror = () => reject(new Error("Не вдалося відкрити зображення."));
        img.src = String(reader.result);
      };
      reader.readAsDataURL(file);
    });
  }
  function mountProfile() {
    const page = ui.page("profile", "Твій Lunarix", "Профіль");
    refs.avatar = ui.el("span", { class: "avatar profile-avatar" }, "L");
    refs.file = ui.el("input", { type: "file", accept: "image/png,image/jpeg,image/webp,image/gif", hidden: true });
    refs.remove = ui.button("Прибрати", () => api.invoke("clear_avatar").then(() => { showAvatar(null, refs.name.value); api.notify("Аватар прибрано.", true); }).catch(ui.fail(api)), "button quiet compact");
    refs.name = ui.el("input", { maxlength: 24, placeholder: "Відображуване ім'я", autocomplete: "off", spellcheck: "false" });
    refs.account = ui.el("p", { class: "field-help" });
    refs.share = ui.el("input", { type: "checkbox" });
    refs.see = ui.el("input", { type: "checkbox" });
    refs.subscription = ui.el("p", { class: "access-title", text: "Перевіряємо підписку…" });
    refs.file.addEventListener("change", async () => {
      const file = refs.file.files[0];
      refs.file.value = "";
      try {
        const png = await toPng(file);
        showAvatar(await api.invoke("set_avatar", { png }), refs.name.value);
        api.notify("Аватар оновлено.", true);
      } catch (error) { api.notify(ui.message(api, error)); }
    });
    page.append(
      ui.el("p", { class: "muted section-intro", text: "Змініть відображуване ім'я та аватар. Вхід до акаунту — за email і паролем." }),
      ui.el("section", { class: "settings-section profile-top" }, refs.avatar,
        ui.el("div", { class: "grow" },
          ui.el("label", {}, "Відображуване ім'я", refs.name), refs.account,
          ui.el("div", { class: "row-actions" }, ui.button("Обрати аватар", () => refs.file.click(), "button compact"), refs.remove, refs.file))),
      ui.el("section", { class: "settings-section" }, ui.el("h2", { text: "Косметика" }),
        ui.el("label", { class: "check-label" }, refs.share, ui.el("span", { text: "Показувати мою косметику іншим гравцям" })),
        ui.el("label", { class: "check-label" }, refs.see, ui.el("span", { text: "Бачити косметику інших гравців" }))),
      ui.el("section", { class: "settings-section" }, ui.el("p", { class: "eyebrow", text: "Підписка Lunarix" }), refs.subscription,
        ui.button("Кабінет і ключі на сайті ↗", () => api.invoke("open_site").catch(ui.fail(api)), "button compact")),
      ui.el("div", { class: "form-footer" }, ui.el("span", { class: "muted", text: "Профіль передається у гру через lunarix/profile." }),
        ui.button("Зберегти профіль", saveProfile, "button primary")));
  }
  async function saveProfile() {
    const name = refs.name.value.trim();
    if ([...name].length > 24) { api.notify("Відображуване ім'я має бути до 24 символів."); return; }
    try {
      await api.invoke("save_profile", { displayName: name, shareCosmetics: refs.share.checked, seeOtherCosmetics: refs.see.checked });
      await api.refreshSettings();
      api.notify("Профіль збережено!", true);
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  // ── Alts ──
  async function loadAlts() {
    const data = await api.invoke("alts_list");
    renderAlts(data);
  }
  function renderAlts(data) {
    const current = String(data?.current || "Player");
    ui.clear(refs.activeHead).append(ui.head(api, current, 44));
    refs.activeTitle.textContent = `Активний акаунт: ${current}`;
    ui.clear(refs.alts);
    const alts = Array.isArray(data?.alts) ? data.alts : [];
    for (const name of alts) {
      const isCurrent = name === current;
      refs.alts.append(ui.card(ui.head(api, name, 36),
        ui.el("div", { class: "grow" }, ui.el("strong", { text: name }), ui.el("p", { class: "muted small", text: isCurrent ? "● Поточний вибраний акаунт" : "Локальний збережений акаунт" })),
        ui.el("div", { class: "row-actions" },
          isCurrent ? null : ui.button("✔ Обрати", () => selectAlt(name), "button primary compact"),
          !isCurrent && alts.length > 1 ? ui.el("button", { class: "button quiet compact", type: "button", "aria-label": `Видалити ${name}`, text: "Видалити", onclick: () => removeAlt(name) }) : null)));
    }
  }
  async function selectAlt(name) {
    try {
      renderAlts(await api.invoke("alts_select", { name }));
      await api.refreshSettings();
      api.notify(`Акаунт «${name}» успішно обрано для запуску гри!`, true);
    } catch (error) { api.notify(ui.message(api, error)); }
  }
  async function removeAlt(name) {
    if (!(await ui.confirm("Видалити акаунт?", `«${name}» буде прибрано з альт менеджера.`, "Видалити"))) return;
    api.invoke("alts_remove", { name }).then(renderAlts).catch(ui.fail(api));
  }
  async function addAlt() {
    const values = await ui.dialog({ title: "Додати новий акаунт", description: "Введіть нікнейм для гри та синхронізації", submit: "Додати",
      fields: [{ name: "name", label: "Нікнейм гравця", required: true, maxlength: 64 }] });
    if (!values) return;
    if (values.name.trim().length < 3) { api.notify("Нікнейм має містити щонайменше 3 символи!"); return; }
    api.invoke("alts_add", { name: values.name.trim() }).then(renderAlts).catch(ui.fail(api));
  }
  function mountAlts() {
    const page = ui.page("alts", "Керування акаунтами та швидке перемикання", "Альт менеджер", ui.button("+ Додати акаунт", addAlt, "button primary compact"));
    refs.activeHead = ui.el("span");
    refs.activeTitle = ui.el("h2");
    refs.alts = ui.el("div", { class: "item-list" });
    page.append(ui.el("section", { class: "settings-section active-alt" }, refs.activeHead,
      ui.el("div", {}, refs.activeTitle, ui.el("p", { class: "muted small", text: "Цей акаунт зараз активний у Lunarix Client та готовий до запуску гри." }))), refs.alts);
  }
  (window.LunarixExtensions ||= []).push({
    tabs: [{ id: "profile", label: "Профіль" }, { id: "alts", label: "Альт менеджер" }],
    mount(context) { api = context; mountProfile(); mountAlts(); },
    async enter(id) {
      if (!api.state.bridge) return;
      if (id === "profile") await loadProfile().catch(ui.fail(api));
      if (id === "alts") await loadAlts().catch(ui.fail(api));
    },
    render() {
      if (!api || !refs.subscription) return;
      const sub = api.state.subscription;
      const active = Boolean(api.state.account && sub?.active === true);
      refs.subscription.textContent = !api.state.account ? "Увійди в акаунт, щоб перевірити підписку" : active
        ? `Активна · ${String(sub.plan || "").toLowerCase() === "lifetime" ? "назавжди" : `${Number.isFinite(sub.days_left) ? sub.days_left : "—"} дн.`}`
        : "Підписки немає";
    },
    settingsLoaded(settings) {
      if (refs.activeTitle && settings?.username) refs.activeTitle.textContent = `Активний акаунт: ${settings.username}`;
    }
  });
})();
