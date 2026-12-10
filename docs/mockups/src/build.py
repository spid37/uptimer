"""Generate the status-page mockup HTML.

Run from anywhere:

    python3 docs/mockups/src/build.py

Images are the brand cut-outs in brand/png/. Screenshot them with render.py.
"""

import pathlib
import random

ROOT = pathlib.Path(__file__).resolve().parent
# brand assets relative to this file (docs/mockups/src)
IMG = "../../../brand/png"
SVG = "../../../brand/svg"
random.seed(4)


def bars(kind):
    # 60 bars = last 60 min at 60s
    out = []
    for i in range(60):
        if kind == "site":
            c = "none" if i < 22 else "up"
        else:
            c = "none" if i < 14 else ("down" if i >= 54 else "up")
        out.append(f'<i class="b {c}"></i>')
    return "".join(out)


def wordmark(theme, cls=""):
    name = "wordmark-white.svg" if theme == "dark" else "wordmark.svg"
    klass = "wm sm" if cls == "sm" else "wm"
    return f'<img class="{klass}" src="{SVG}/{name}" alt="uptimer">'


def service(name, url, state, stats):
    st = "".join(
        f'<div class="stat"><span>{k}</span><strong class="{c}">{v}</strong></div>'
        for k, v, c in stats
    )
    return f'''<article class="card svc {state}">
  <div class="svc-head">
    <span class="dot {state}"></span><span class="svc-name">{name}</span><span class="pill">HTTP</span>
    <span class="url">{url}</span>
    <span class="state {state}">{"up" if state == "up" else "down"}</span>
  </div>
  <div class="bars">{bars(name)}</div>
  <div class="axis"><span class="ax-l"></span><span>now</span></div>
  <div class="stats">{st}</div>
</article>'''


def page(state, theme):
    dark = theme == "dark"
    sfx = "-sticker" if dark else ""
    up = state == "up"
    hero_src = f"{IMG}/mascot-hero{sfx}.png"
    if up:
        hero = f'''<section class="hero ok"><img class="mascot" src="{hero_src}" alt="">
<div><p class="eyebrow"><span class="dot up pulse"></span>Operational</p><h1>All 1 service is up</h1>
<p class="sub">Everything's answering. Last check 12s ago.</p></div></section>'''
        svcs = service(
            "site",
            "https://example.com",
            "up",
            [("24h", "100%", ""), ("7d", "100%", ""), ("30d", "100%", ""), ("latency", "39 ms", ""), ("every", "60s", "")],
        )
        inc = f'''<div class="card empty"><img src="{IMG}/mascot-up{sfx}.png" alt=""><div><strong>No incidents. Nice and quiet.</strong><span>We'll log anything that goes down here.</span></div></div>'''
        count = "1 service"
    else:
        hero = f'''<section class="hero bad"><img class="mascot" src="{IMG}/mascot-down{sfx}.png" alt="">
<div><p class="eyebrow"><span class="dot down"></span>1 of 2 services down</p><h1>api is down</h1>
<p class="sub">Down since 10:42 pm, 6 min ago. Last response: HTTP 502.</p></div></section>'''
        svcs = service(
            "api",
            "https://api.example.com",
            "down",
            [("24h", "99.6%", "warn"), ("7d", "99.9%", ""), ("30d", "99.98%", ""), ("latency", "—", ""), ("every", "60s", "")],
        )
        svcs += service(
            "site",
            "https://example.com",
            "up",
            [("24h", "100%", ""), ("7d", "100%", ""), ("30d", "100%", ""), ("latency", "39 ms", ""), ("every", "60s", "")],
        )
        inc = '''<div class="card tbl"><div class="thead"><span>Service</span><span>Started</span><span>Duration</span><span>Reason</span></div>
<div class="row open"><span class="c-svc"><span class="dot down"></span>api<span class="tag">Open</span></span><span class="c-start"><em>Started</em>10:42 pm</span><span class="c-dur"><em>Duration</em>6 min</span><span class="c-why"><em>Reason</em><code>HTTP 502</code></span></div></div>'''
        count = "2 services"
    return f'''<!doctype html><html class="{theme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<link rel="stylesheet" href="style.css"><title>uptimer status</title></head><body>
<div class="wrap">
<header class="top"><a class="brand"><img class="mark" src="{hero_src}" alt="">{wordmark(theme)}</a><span class="updated">Status · updated 11:00 pm</span></header>
{hero}
<div class="sec"><h2>Services</h2><span>{count} · last <span class="win"></span></span></div>
{svcs}
<div class="sec"><h2>Incidents</h2>{"" if up else '<span class="open-count">1 open</span>'}</div>
{inc}
<footer>Configured via <code>monitors.json</code> / <code>channels.json</code> · <span class="nw">alerts: none configured</span><br><span class="pow">Powered by {wordmark(theme, "sm")}</span></footer>
</div></body></html>'''


for s in ["up", "down"]:
    for t in ["dark", "light"]:
        (ROOT / f"status-{s}-{t}.html").write_text(page(s, t))
print("wrote", ROOT)
