// Email-code signup confirmation and two-factor login (design/auth-flow.md
// §1, §3): authenticator app (Supabase TOTP) or a code sent to email.
(() => {
  "use strict";
  const ui = window.LunarixUI;
  let api;
  const r = {};
  const COOLDOWN = 60;
  const codeInput = (label) => ui.el("input", { inputmode: "numeric", autocomplete: "one-time-code", maxlength: 7, placeholder: "123456", "aria-label": label, class: "code-input" });
  const run = async (button, work) => {
    if (button.disabled) return;
    button.disabled = true;
    try { await work(); } catch (error) { api.notify(ui.message(api, error)); } finally { button.disabled = false; api.render(); }
  };
  async function adopt(view, message) {
    api.state.account = view;
    api.state.subscription = view?.subscription ?? null;
    await api.finishAuth().catch(() => {});
    api.render();
    if (message) api.notify(message, true);
  }
  // ── Signup code step ──
  function mountCode() {
    const panel = document.querySelector("#signed-out .auth-panel");
    r.codeInput = codeInput("Код із листа");
    r.codeEmail = ui.el("strong");
    r.resend = ui.button("Надіслати код ще раз", () => resend(), "button quiet compact");
    r.verify = ui.button("Підтвердити", () => run(r.verify, async () => {
      const p = api.state.pendingEmail;
      const view = await api.invoke("verify_signup", { email: p.email, code: r.codeInput.value, remember: p.remember !== false });
      api.state.pendingEmail = null;
      r.codeInput.value = "";
      await adopt(view, "Пошту підтверджено. Вхід виконано.");
    }), "button primary full-width");
    r.codeInput.addEventListener("keydown", (e) => { if (e.key === "Enter") r.verify.click(); });
    r.codePanel = ui.el("div", { class: "code-panel", hidden: true },
      ui.el("h2", { text: "Підтвердь пошту" }),
      ui.el("p", { class: "muted" }, "Ми надіслали 6-значний код на ", r.codeEmail, ". Введи його нижче."),
      ui.el("label", {}, "Код підтвердження", r.codeInput), r.verify,
      ui.el("div", { class: "row-actions start" }, r.resend, ui.button("Назад до входу", () => { api.state.pendingEmail = null; api.render(); }, "button quiet compact")));
    panel.append(r.codePanel);
  }
  async function resend(auto = false) {
    const p = api.state.pendingEmail;
    if (!p) return;
    const wait = COOLDOWN - Math.floor((Date.now() - (p.resentAt || 0)) / 1000);
    if (wait > 0) { if (!auto) api.notify(`Надіслати ще раз можна через ${wait} с.`); return; }
    try { await api.invoke("resend_signup", { email: p.email }); p.resentAt = Date.now(); api.notify("Новий код надіслано на пошту.", true); }
    catch (error) { api.notify(ui.message(api, error)); }
    api.render();
  }
  // ── Second factor at login ──
  function mountStep() {
    const signedIn = document.getElementById("signed-in");
    r.totpCode = codeInput("Код із застосунку");
    r.mailCode = codeInput("Код із листа");
    r.totpVerify = ui.button("Підтвердити", () => run(r.totpVerify, async () => adopt(await api.invoke("verify_totp", { code: r.totpCode.value }), "Вхід підтверджено.")), "button primary");
    r.mailSend = ui.button("Надіслати код на пошту", () => run(r.mailSend, async () => { await api.invoke("send_email_code"); api.notify("Код надіслано на пошту.", true); }), "button compact");
    r.mailVerify = ui.button("Підтвердити", () => run(r.mailVerify, async () => adopt(await api.invoke("verify_email_code", { code: r.mailCode.value, enable: false }), "Вхід підтверджено.")), "button primary");
    r.totpBox = ui.el("div", { class: "factor-box" }, ui.el("p", { class: "muted", text: "Введи 6-значний код із Google Authenticator або іншого застосунку." }), ui.el("div", { class: "input-actions" }, r.totpCode, r.totpVerify));
    r.mailBox = ui.el("div", { class: "factor-box" }, ui.el("p", { class: "muted", text: "Ми надішлемо код на твою пошту. Він діє 10 хвилин." }), ui.el("div", { class: "input-actions" }, r.mailCode, r.mailVerify), r.mailSend);
    r.step = ui.el("section", { class: "settings-section factor-step", hidden: true },
      ui.el("p", { class: "eyebrow", text: "Двофакторний захист" }), ui.el("h2", { text: "Підтвердь, що це ти" }), r.totpBox, r.mailBox);
    signedIn.prepend(r.step);
  }
  // ── Security settings ──
  function mountSettings() {
    r.status = ui.el("p", { class: "muted" });
    r.enroll = ui.el("div", { class: "enroll", hidden: true });
    r.enableTotp = ui.button("Підключити застосунок-автентифікатор", enrollTotp, "button compact");
    r.disableTotp = ui.button("Вимкнути застосунок", () => run(r.disableTotp, async () => adopt(await api.invoke("disable_totp"), "Застосунок-автентифікатор вимкнено.")), "button quiet compact");
    r.enableMail = ui.button("Увімкнути код на пошту", enableMail, "button compact");
    r.disableMail = ui.button("Вимкнути код на пошту", () => run(r.disableMail, async () => adopt(await api.invoke("disable_email_code"), "Код на пошту вимкнено.")), "button quiet compact");
    r.security = ui.el("section", { class: "subscription-panel security-panel" },
      ui.el("p", { class: "eyebrow", text: "Безпека" }), ui.el("h2", { text: "Двофакторний захист" }), r.status,
      ui.el("div", { class: "row-actions start" }, r.enableTotp, r.disableTotp, r.enableMail, r.disableMail), r.enroll);
    document.getElementById("signed-in").append(r.security);
  }
  async function enrollTotp() {
    await run(r.enableTotp, async () => {
      const e = await api.invoke("enroll_totp");
      const code = codeInput("Перший код із застосунку");
      const confirm = ui.button("Підтвердити підключення", () => run(confirm, async () => {
        await adopt(await api.invoke("confirm_totp", { factorId: e.factor_id, code: code.value }), "Застосунок-автентифікатор підключено.");
        r.enroll.hidden = true; ui.clear(r.enroll);
      }), "button primary compact");
      ui.clear(r.enroll).append(
        ui.el("p", { class: "muted", text: "Скануй QR у Google Authenticator, Authy або іншому застосунку, потім введи код." }),
        ui.el("div", { class: "qr-row" }, ui.el("img", { class: "qr", src: e.qr_code, alt: "QR-код для застосунку-автентифікатора", width: 176, height: 176 }),
          ui.el("div", {}, ui.el("p", { class: "small muted", text: "Або введи ключ вручну:" }), ui.el("code", { class: "secret", text: e.secret }),
            ui.el("div", { class: "input-actions" }, code, confirm))));
      r.enroll.hidden = false;
    });
  }
  async function enableMail() {
    await run(r.enableMail, async () => {
      await api.invoke("send_email_code");
      const code = codeInput("Код із листа");
      const confirm = ui.button("Увімкнути", () => run(confirm, async () => {
        await adopt(await api.invoke("verify_email_code", { code: code.value, enable: true }), "Код на пошту під час входу увімкнено.");
        r.enroll.hidden = true; ui.clear(r.enroll);
      }), "button primary compact");
      ui.clear(r.enroll).append(ui.el("p", { class: "muted", text: "Ми надіслали код на пошту. Введи його, щоб увімкнути захист." }), ui.el("div", { class: "input-actions" }, code, confirm));
      r.enroll.hidden = false;
    });
  }
  (window.LunarixExtensions ||= []).push({
    mount(context) { api = context; mountCode(); mountStep(); mountSettings(); },
    pendingCode(autoResend) {
      api.render();
      if (autoResend) resend(true);
      r.codeInput.focus();
    },
    render() {
      if (!api || !r.codePanel) return;
      const p = api.state.pendingEmail;
      const panel = document.querySelector("#signed-out .auth-panel");
      for (const el of panel.children) if (el !== r.codePanel) el.hidden = Boolean(p);
      r.codePanel.hidden = !p;
      if (p) {
        r.codeEmail.textContent = p.email;
        const wait = COOLDOWN - Math.floor((Date.now() - (p.resentAt || 0)) / 1000);
        r.resend.textContent = wait > 0 ? `Надіслати ще раз (${wait} с)` : "Надіслати код ще раз";
        if (wait > 0) setTimeout(() => api.render(), 1000);
      }
      const f = api.state.account?.second_factor || { satisfied: true, totp: false, email: false };
      r.step.hidden = !api.state.account || f.satisfied !== false;
      r.totpBox.hidden = !f.totp;
      r.mailBox.hidden = !f.email || f.totp;
      r.security.hidden = !api.state.account || f.satisfied === false;
      r.status.textContent = f.totp ? "Увімкнено: застосунок-автентифікатор (Google Authenticator тощо)." : f.email ? "Увімкнено: код на пошту під час кожного входу." : "Вимкнено. Обери один спосіб: застосунок або код на пошту.";
      r.enableTotp.hidden = f.totp || f.email;
      r.enableMail.hidden = f.totp || f.email;
      r.disableTotp.hidden = !f.totp;
      r.disableMail.hidden = !f.email;
    }
  });
})();
