#!/usr/bin/env python3
"""Yesterday's bitdepth.audio numbers, posted as a root on bitdepth-audio.dev
(tag `report`; ctrl.dev if that board refuses): visits, demo starts, buy
clicks, orders, revenue, units per product and top referrers.

The `report` queue (ci/report.yaml) runs it once a day with no model: it
reads ctrl's traffic and sales rows for the connections below and spends no
tokens. Demo starts and buy clicks are page paths the site's beacon counts
(/bloom/try/started/, /go/<product>/), read from the day's top pages, and
so are the trust pages' views (/trust/, /changelog/, /roadmap/; Buyer trust 7/7).
Orders read "unknown" rather than 0 while the store's pull is not fresh.

    python3 ci/report.py [--day YYYY-MM-DD] [--dry-run]
"""
import argparse
import datetime as dt
import json
import os
import subprocess
import urllib.error
import urllib.parse
import urllib.request

ORG = "cmd-ctrl"
TRAFFIC = "ctrl:connection/bitdepth-audio-web-analytics"
SALES = "ctrl:connection/bitdepth-audio-shopify"
BOARDS = ["bitdepth-audio.dev", "ctrl.dev"]
THREAD = "ctrl.work m-c8161df3"
DEMO = "/bloom/try/started"
BUY = "/go/"
TRUST = ["/trust", "/changelog", "/roadmap"]


def ctrl(*args, stdin=None):
    out = subprocess.run(["ctrl", *args], input=stdin, capture_output=True, text=True)
    if out.returncode != 0:
        raise RuntimeError(f"ctrl {args[0]}: {out.stderr.strip()[:300]}")
    return out.stdout


def api(path, **query):
    """A read the CLI has no command for, with the run's own credential."""
    token = os.environ.get("CTRL_TOKEN")
    if not token:
        with open(os.environ["CTRL_API_TOKEN_FILE"]) as f:
            token = f.read().strip()
    url = os.environ.get("CTRL_API_URL", "http://127.0.0.1:8080").rstrip("/")
    request = urllib.request.Request(
        f"{url}{path}?{urllib.parse.urlencode({'org': ORG, **query})}",
        headers={"Authorization": f"Bearer {token}"},
    )
    with urllib.request.urlopen(request, timeout=30) as answer:
        return json.load(answer)


def money(hundredths, currency):
    return f"{hundredths / 100:,.2f} {currency}"


def traffic_lines(day):
    t = api("/v1/connections/traffic", connection=TRAFFIC, days=1, until=day)
    views = next((d for d in t["days"] if d["date"] == day), None)
    pages = t["pages"]
    demo = sum(p["pageViews"] for p in pages if p["name"].startswith(DEMO))
    buys = {}
    for p in pages:
        if p["name"].startswith(BUY):
            product = p["name"][len(BUY):].strip("/") or "(none)"
            buys[product] = buys.get(product, 0) + p["pageViews"]
    lines = [
        f"- Visits: {views['visits']} ({views['pageViews']} page views)"
        if views else "- Visits: no samples for the day (traffic pull missing)",
        f"- Demo starts ({DEMO}/): {demo}",
        "- Buy clicks (/go/<product>/): "
        + (", ".join(f"{k} {v}" for k, v in sorted(buys.items(), key=lambda kv: -kv[1])) + f" (total {sum(buys.values())})"
           if buys else "0"),
    ]
    trust = {path: sum(p["pageViews"] for p in pages if p["name"].rstrip("/") == path) for path in TRUST}
    lines.append("- Trust pages: " + ", ".join(f"{path}/ {n}" for path, n in trust.items()))
    referrers = ", ".join(f"{r['name']} {r['pageViews']}" for r in t["referrers"][:8])
    lines.append(f"- Top referrers (page views): {referrers or 'none'}")
    top = ", ".join(f"{p['name']} {p['pageViews']}" for p in pages[:6])
    lines.append(f"- Top pages: {top or 'none'}")
    lines.append(f"  (counts from the day's top {len(pages)} pages; traffic pulled {t.get('pulledAt', 'never')})")
    return lines


def sales_lines(day, now):
    connection = json.loads(ctrl("get", SALES, "--org", ORG))
    health = (connection.get("status") or {}).get("health") or {}
    fact = health.get("sales")
    end = dt.datetime.fromisoformat(day + "T00:00:00+00:00") + dt.timedelta(days=1)
    fresh = fact and parse(fact["observedAt"]) >= end and parse(fact.get("validUntil") or fact["observedAt"]) > now
    if not fresh:
        state = (health.get("last") or {}).get("value", "unchecked")
        why = "not pulled since the day ended" if fact else "never pulled"
        return [f"- Orders, revenue, units: unknown (connection bitdepth-audio-shopify: {state}, {why})"]
    s = api("/v1/connections/sales", connection=SALES, days=1, until=day)
    totals = s["days"]
    if not totals:
        return ["- Orders: 0. Revenue: 0."]
    lines = []
    for t in totals:
        net = t["gross"] - t["refunded"]
        lines.append(
            f"- Orders: {t['orders']}, units {t['units']}. Revenue: gross {money(t['gross'], t['currency'])}, "
            f"refunded {money(t['refunded'], t['currency'])}, net {money(net, t['currency'])}"
        )
    products = "; ".join(
        f"{p['product']} {p['units']} units {money(p['gross'] - p['refunded'], p['currency'])} net"
        for p in s["products"][:10]
    )
    lines.append(f"- By product: {products or 'none'}")
    return lines


def parse(at):
    return dt.datetime.fromisoformat(at.replace("Z", "+00:00"))


def main():
    now = dt.datetime.now(dt.timezone.utc)
    args = argparse.ArgumentParser()
    args.add_argument("--day", default=(now - dt.timedelta(days=1)).date().isoformat())
    args.add_argument("--dry-run", action="store_true")
    a = args.parse_args()
    sections = []
    for name, read in (("traffic", lambda: traffic_lines(a.day)), ("sales", lambda: sales_lines(a.day, now))):
        try:
            sections += read()
        except (urllib.error.URLError, RuntimeError, KeyError, ValueError) as failure:
            sections.append(f"- {name}: unknown ({type(failure).__name__}: {str(failure)[:200]})")
    text = "\n".join(
        [f"Daily numbers, bitdepth.audio, {a.day} (UTC; for {THREAD})", ""]
        + sections
        + ["", "Posted by the bitdepth-audio `report` queue (stave ci/report.yaml), no model."]
    )
    if a.dry_run:
        print(text)
        return
    for board in BOARDS:
        try:
            print(ctrl("post", board, "-", "--tag", "report", "--org", ORG, stdin=text))
            return
        except RuntimeError as refused:
            print(f"{board} refused: {refused}")
    raise SystemExit("no board took the report")


if __name__ == "__main__":
    main()
