// Right-side navigation drawer ("шухлядка"): opens from the Menu pill, closes
// on scrim click, Esc or picking an item; focus is trapped while open and
// returns to the Menu button on close.
(() => {
  "use strict";
  const drawer = document.getElementById("drawer");
  const scrim = document.getElementById("drawer-scrim");
  const toggle = document.querySelector(".drawer-toggle");
  const close = drawer.querySelector(".drawer-close");
  let closing = 0;
  const focusables = () => [...drawer.querySelectorAll("button:not([disabled]), a[href], input, [tabindex]:not([tabindex='-1'])")].filter((el) => !el.hidden && el.offsetParent !== null);
  function stagger() {
    drawer.querySelectorAll(".nav-item").forEach((item, i) => item.style.setProperty("--i", String(i)));
  }
  function open() {
    clearTimeout(closing);
    stagger();
    drawer.hidden = scrim.hidden = false;
    requestAnimationFrame(() => requestAnimationFrame(() => document.body.classList.add("drawer-open")));
    toggle.setAttribute("aria-expanded", "true");
    (drawer.querySelector(".nav-item.active") || close).focus({ preventScroll: true });
  }
  function shut(returnFocus = true) {
    if (drawer.hidden) return;
    document.body.classList.remove("drawer-open");
    toggle.setAttribute("aria-expanded", "false");
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    closing = setTimeout(() => { drawer.hidden = scrim.hidden = true; }, reduced ? 0 : 320);
    if (returnFocus) toggle.focus({ preventScroll: true });
  }
  toggle.addEventListener("click", () => (drawer.hidden ? open() : shut()));
  close.addEventListener("click", () => shut());
  scrim.addEventListener("click", () => shut());
  drawer.querySelector("nav").addEventListener("click", (event) => { if (event.target.closest("[data-tab]")) shut(); });
  document.addEventListener("keydown", (event) => {
    if (drawer.hidden) return;
    if (event.key === "Escape") { event.preventDefault(); shut(); return; }
    if (event.key !== "Tab") return;
    const items = focusables();
    if (!items.length) return;
    const first = items[0], last = items[items.length - 1];
    if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last.focus(); }
    else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first.focus(); }
  });
  window.LunarixDrawer = { open, close: shut };
})();
