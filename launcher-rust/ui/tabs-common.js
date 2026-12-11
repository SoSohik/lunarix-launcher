// Shared DOM helpers for the ported Python tabs. Data is only ever inserted
// as text nodes / attributes (never innerHTML), images only as data: URLs.
(() => {
  "use strict";
  const ui = {};
  ui.el = (tag, props = {}, ...children) => {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(props || {})) {
      if (value === undefined || value === null || value === false) continue;
      if (key === "class") node.className = value;
      else if (key === "text") node.textContent = String(value);
      else if (key.startsWith("on") && typeof value === "function") node.addEventListener(key.slice(2), value);
      else if (key === "dataset") Object.assign(node.dataset, value);
      else if (value === true) node.setAttribute(key, "");
      else node.setAttribute(key, String(value));
    }
    for (const child of children.flat()) {
      if (child === null || child === undefined || child === false) continue;
      node.append(child instanceof Node ? child : document.createTextNode(String(child)));
    }
    return node;
  };
  ui.clear = (node) => { while (node.firstChild) node.firstChild.remove(); return node; };
  ui.page = (id, eyebrow, title, ...actions) => {
    const page = ui.el("section", { id: `page-${id}`, class: "page ported", hidden: true });
    page.append(ui.el("div", { class: "page-heading" },
      ui.el("div", {}, ui.el("p", { class: "eyebrow", text: eyebrow }), ui.el("h1", { text: title, dataset: { i18n: `tab_${id}` } })),
      ui.el("div", { class: "heading-actions" }, ...actions)));
    document.querySelector(".workspace").append(page);
    return page;
  };
  ui.empty = (message) => ui.el("p", { class: "empty-state muted", text: message });
  ui.card = (...children) => ui.el("article", { class: "item-card" }, ...children);
  ui.button = (label, onclick, cls = "button compact") => ui.el("button", { class: cls, type: "button", text: label, onclick });
  // Backend errors of the ported commands are curated Ukrainian sentences.
  ui.message = (api, error) => {
    const value = typeof error === "string" ? error : String(error?.message || "");
    if (value && value.length < 220 && /[а-яіїєґ]/i.test(value) && !/https?:|eyJ|bearer|token/i.test(value)) return api.redact(value);
    return api.safeError(error);
  };
  ui.fail = (api) => (error) => api.notify(ui.message(api, error));
  ui.formatBytes = (bytes) => `${(Number(bytes || 0) / 1024 / 1024).toLocaleString("uk-UA", { maximumFractionDigits: 1 })} МБ`;
  ui.formatCount = (n) => Number(n || 0).toLocaleString("uk-UA");
  ui.date = (value) => {
    const date = typeof value === "number" ? new Date(value * 1000) : new Date(String(value || ""));
    return Number.isNaN(date.getTime()) ? "" : date.toLocaleString("uk-UA", { dateStyle: "short", timeStyle: "short" });
  };
  const initials = (name) => String(name || "?").trim().charAt(0).toUpperCase() || "?";
  const heads = new Map();
  // Avatar with a letter placeholder. A Lunarix profile picture has priority,
  // while the Minecraft skin is used only when the profile has no picture.
  ui.head = (api, username, size = 36, photo = null) => {
    const box = ui.el("span", { class: "head", "aria-hidden": "true", text: initials(username) });
    box.style.width = box.style.height = `${size}px`; // CSSOM, allowed by the CSP
    const key = String(username || "").toLowerCase();
    if (!api.state.bridge) return box;
    const show = (url) => {
      if (typeof url !== "string" || !url.startsWith("data:image/")) return false;
      ui.clear(box).append(ui.el("img", { src: url, alt: "", width: size, height: size }));
      return true;
    };
    const skin = () => {
      if (!/^[a-z0-9_]{1,32}$/.test(key)) return;
      if (!heads.has(key)) heads.set(key, api.invoke("skin_head", { username }).catch(() => null));
      heads.get(key).then(show);
    };
    if (typeof photo === "string" && photo.startsWith("https://")) {
      api.invoke("catalog_image", { url: photo }).then(show).catch(() => {});
    } else skin();
    return box;
  };
  ui.icon = (api, url, size = 40) => {
    const box = ui.el("span", { class: "head icon", "aria-hidden": "true" });
    box.style.width = box.style.height = `${size}px`;
    if (typeof url === "string" && url.startsWith("https://") && api.state.bridge) {
      api.invoke("catalog_image", { url }).then((data) => {
        if (typeof data === "string" && data.startsWith("data:image/")) box.append(ui.el("img", { src: data, alt: "", width: size, height: size }));
      }).catch(() => {});
    }
    return box;
  };
  // Accessible modal form. fields: [{name,label,value,placeholder,type,maxlength}]
  ui.dialog = ({ title, description, fields = [], submit = "Готово", danger = false }) => new Promise((resolve) => {
    const form = ui.el("form", { class: "dialog-form" });
    for (const field of fields) {
      const input = field.type === "textarea"
        ? ui.el("textarea", { name: field.name, placeholder: field.placeholder, maxlength: field.maxlength })
        : ui.el("input", { name: field.name, type: field.type || "text", placeholder: field.placeholder, maxlength: field.maxlength, autocomplete: "off", spellcheck: "false" });
      input.value = field.value ?? "";
      if (field.required) input.required = true;
      form.append(ui.el("label", {}, field.label, input));
    }
    const close = (value) => { overlay.remove(); resolve(value); };
    form.append(ui.el("div", { class: "dialog-actions" },
      ui.el("button", { class: "button quiet", type: "button", text: "Скасувати", onclick: () => close(null) }),
      ui.el("button", { class: danger ? "button danger-button" : "button primary", type: "submit", text: submit })));
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      if (!form.reportValidity()) return;
      const values = {};
      for (const field of fields) values[field.name] = form.elements[field.name].value;
      close(values);
    });
    const box = ui.el("div", { class: "dialog", role: "dialog", "aria-modal": "true", "aria-label": title },
      ui.el("h2", { text: title }), description ? ui.el("p", { class: "muted", text: description }) : null, form);
    const overlay = ui.el("div", { class: "overlay" }, box);
    overlay.addEventListener("keydown", (event) => { if (event.key === "Escape") close(null); });
    overlay.addEventListener("mousedown", (event) => { if (event.target === overlay) close(null); });
    document.body.append(overlay);
    (form.querySelector("input,textarea") || form.querySelector("button[type=submit]")).focus();
  });
  ui.confirm = (title, description, submit = "Так", danger = true) =>
    ui.dialog({ title, description, submit, danger }).then((value) => value !== null);
  ui.segments = (items, onSelect) => {
    const bar = ui.el("div", { class: "segments", role: "tablist" });
    const select = (id) => {
      for (const b of bar.children) {
        const on = b.dataset.id === id;
        b.classList.toggle("active", on);
        b.setAttribute("aria-selected", String(on));
      }
      onSelect(id);
    };
    for (const [id, label] of items) bar.append(ui.el("button", { type: "button", role: "tab", dataset: { id }, text: label, onclick: () => select(id) }));
    bar.select = select;
    return bar;
  };
  ui.pager = (onMove) => {
    const prev = ui.button("◀ Назад", () => onMove(-1), "button quiet compact");
    const next = ui.button("Вперед ▶", () => onMove(1), "button quiet compact");
    const label = ui.el("span", { class: "muted small", text: "Сторінка 1 з 1" });
    const bar = ui.el("div", { class: "pager" }, prev, label, next);
    bar.update = (page, pages) => {
      label.textContent = `Сторінка ${page + 1} з ${Math.max(1, pages)}`;
      prev.disabled = page <= 0;
      next.disabled = page + 1 >= pages;
    };
    return bar;
  };
  ui.listenContent = (handler) => {
    window.__TAURI__?.event?.listen?.("content-progress", ({ payload }) => handler(payload)).catch?.(() => {});
  };
  window.LunarixUI = ui;
})();
