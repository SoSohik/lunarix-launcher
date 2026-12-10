#!/usr/bin/env python3
"""Real launcher Friends extension + synthetic command boundary. No live services.

uv run --with playwright python tests/social/ui.py [--before-js /tmp/base-tabs-social.js]
"""
import argparse
import asyncio
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread

from playwright.async_api import async_playwright, expect

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT.parent / "evidence"
HTML = """<!doctype html><html lang="uk"><meta charset="utf-8">
<link rel="stylesheet" href="/ui/fonts.css"><link rel="stylesheet" href="/ui/styles.css">
<link rel="stylesheet" href="/ui/tabs-shared.css"><link rel="stylesheet" href="/ui/tabs-ported.css">
<body><main class="workspace" style="margin:0;width:100%;padding:24px">
<p class="eyebrow">LUNARIX · SYNTHETIC LOCAL UI FIXTURE</p><p id="notice" role="status"></p></main>
<script src="/ui/tabs-common.js"></script><script src="/social-under-test.js"></script>
<script src="/tests/social/ui_fixture.js"></script></body></html>"""


class Handler(SimpleHTTPRequestHandler):
    script = None

    def log_message(self, *_):
        pass

    def do_GET(self):
        path = self.path.split("?")[0]
        if path in ("/fixture", "/social-under-test.js"):
            body = HTML if path == "/fixture" else self.script.read_text()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8" if path == "/fixture" else "text/javascript; charset=utf-8")
            self.end_headers()
            self.wfile.write(body.encode())
        else:
            super().do_GET()


async def main(before):
    OUT.mkdir(exist_ok=True)
    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(Handler, directory=str(ROOT)))
    Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/fixture"
    Handler.script = ROOT / "ui/tabs-social.js"
    async with async_playwright() as p:
        browser = await p.chromium.launch()
        ctx = await browser.new_context(viewport={"width": 1100, "height": 700}, device_scale_factor=2)
        page = await ctx.new_page()
        errors = []
        page.on("pageerror", lambda e: errors.append(str(e)))
        await page.route("**/*", lambda route: route.continue_() if route.request.url.startswith(f"http://127.0.0.1:{server.server_port}/") else route.abort())

        async def load(mode="ready"):
            await page.goto(f"{url}?mode={mode}")
            await page.evaluate("window.ready")

        async def shot(name):
            await page.evaluate("document.fonts.ready")
            await page.evaluate("document.getAnimations().forEach(a => a.finish())")
            await page.screenshot(path=str(OUT / name))

        async def called(name):
            return await page.evaluate("(n) => calls.filter(c => c.name === n)", name)

        await load()
        await expect(page.get_by_text("Підтверджений профіль: @Orbit")).to_be_visible()
        assert not await page.locator(".presence").count()
        assert "UNTRUSTED_METADATA" not in await page.locator("#page-friends").inner_text()
        await shot("launcher-after.png")
        await page.get_by_role("tab", name="Заявки", exact=True).click()
        await shot("launcher-requests.png")
        await page.get_by_role("button", name="Прийняти", exact=True).click()
        await expect(page.get_by_text("Вхідні заявки (0)")).to_be_visible()
        assert (await called("friend_request_accept"))[-1]["args"] == {"id": "20"}
        await page.get_by_role("button", name="Скасувати", exact=True).click()
        await expect(page.get_by_text("Надіслані заявки (0)")).to_be_visible()
        await page.get_by_role("tab", name="Друзі Lunarix", exact=True).click()
        await page.locator(".item-card").filter(has=page.get_by_text("Comet", exact=True)).get_by_role("button", name="Видалити").click()
        await page.get_by_role("dialog").get_by_role("button", name="Видалити", exact=True).click()
        await expect(page.get_by_text("Comet", exact=True)).to_have_count(0)
        assert (await called("friend_remove"))[-1]["args"] == {"id": "10"}
        print("PASS: accept, cancel, confirmed remove by accepted edge ID + refresh")

        await load()
        await page.get_by_role("tab", name="Знайти гравця", exact=True).click()
        await page.get_by_label("Пошук нікнейму", exact=True).fill("N")
        await expect(page.get_by_role("button", name="Знайти гравця", exact=True)).to_be_disabled()
        await page.get_by_label("Пошук нікнейму", exact=True).fill("No")
        await page.get_by_role("button", name="Знайти гравця", exact=True).click()
        await page.get_by_text("Про гравця", exact=True).click()
        await expect(page.get_by_text("<img src=x onerror=alert(1)>", exact=True)).to_be_visible()
        assert await page.locator(".item-card img").count() == 0
        await shot("launcher-search.png")
        await page.evaluate("window.delay=200")
        await page.get_by_role("button", name="Додати в друзі", exact=True).evaluate("(b) => {b.click(); b.click()}")
        await expect(page.get_by_text("Заявку надіслано", exact=True)).to_be_visible()
        assert len(await called("friend_request_send")) == 1
        print("PASS: bounded explicit search, public profile XSS stays text, double-click sends once")

        await load()
        await page.get_by_role("tab", name="Заявки", exact=True).click()
        await page.get_by_role("button", name="Відхилити", exact=True).click()
        await expect(page.get_by_text("Вхідні заявки (0)")).to_be_visible()
        await page.get_by_label("Нікнейм для додавання").fill("Nova")
        await page.evaluate("window.testMode='mutation_error'")
        await page.get_by_role("button", name="+ Додати за ніком", exact=True).click()
        await expect(page.locator("#notice")).to_contain_text("Ви вже друзі")
        assert len(await called("friends_data")) == 3
        print("PASS: decline and duplicate-error refresh without replay")

        for mode, message in [("pending", "ще очікує"), ("unlinked", "не підтверджено"), ("failure", "Не вдалося завантажити")]:
            await load(mode)
            await expect(page.locator(".item-list")).to_contain_text(message)
            await expect(page.get_by_role("button", name="+ Додати за ніком", exact=True)).to_be_disabled()
            assert "RAW_SECRET_SENTINEL" not in await page.locator("body").inner_text()
            await shot(f"launcher-{mode}.png")
            await page.get_by_role("tab", name="Ігрові (Minecraft)", exact=True).click()
            await expect(page.get_by_text("LocalOnly", exact=True)).to_be_visible()
            await page.get_by_label("Нікнейм для додавання").fill("LocalNew")
            await page.get_by_role("button", name="+ Додати в гру", exact=True).click()
            await expect(page.get_by_text("LocalNew", exact=True)).to_be_visible()
        print("PASS: missing RPC, unlinked and safe errors are not empty friends; local file independent")

        await load()
        await page.get_by_role("button", name="Видалити", exact=True).click()
        await page.evaluate("fixtureApi.state.account={id:'other-uid'};fixtureExtension.render()")
        await page.get_by_role("dialog").get_by_role("button", name="Видалити", exact=True).click()
        assert not await called("friend_remove")
        await page.evaluate("fixtureApi.state.account=null;fixtureExtension.render()")
        await expect(page.get_by_text("Потрібен вхід в акаунт").last).to_be_visible()
        await expect(page.get_by_text("Comet", exact=True)).to_have_count(0)

        await load()
        await page.evaluate("window.delay=150; window.inflight=fixtureExtension.enter('friends'); document.querySelector('#page-friends .page-heading button').click();fixtureApi.state.account=null;fixtureExtension.render()")
        await page.wait_for_timeout(250)
        assert not await page.get_by_text("Comet", exact=True).count()
        print("PASS: account switch during confirmation and logout during async read discard stale graph")
        await load()
        await page.set_viewport_size({"width": 1000, "height": 620})
        await shot("launcher-minimum.png")
        assert await page.evaluate("document.documentElement.scrollWidth <= innerWidth")
        await page.set_viewport_size({"width": 1100, "height": 700})
        if before:
            Handler.script = Path(before).resolve()
            await page.goto(url + "?legacy")
            await page.evaluate("window.ready")
            await shot("launcher-before.png")
        assert not errors, errors
        print("PASS: minimum window width; no console errors; synthetic fixture only")
        await browser.close()
    server.shutdown()


if __name__ == "__main__":
    args = argparse.ArgumentParser()
    args.add_argument("--before-js")
    asyncio.run(main(args.parse_args().before_js))
