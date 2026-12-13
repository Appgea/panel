"""Local paywall experiments. Only the read/event WSGI surface belongs behind a public proxy."""
import hashlib
import json
import math
import os
import re
import sqlite3
import time
from contextlib import closing
from pathlib import Path

SLUG = r"[a-z0-9_-]{1,48}"
EVENT = {"view": 1, "checkout": 2, "purchase": 4}


def database(state):
    db = sqlite3.connect(state / "offers.sqlite3")
    db.row_factory = sqlite3.Row
    db.executescript("""
        CREATE TABLE IF NOT EXISTS tests (
            experiment TEXT PRIMARY KEY, variant TEXT, audience TEXT, percent INTEGER, expires INTEGER
        );
        CREATE TABLE IF NOT EXISTS assignments (
            app TEXT, experiment TEXT, enabled INTEGER, PRIMARY KEY(app, experiment)
        );
        CREATE UNIQUE INDEX IF NOT EXISTS current_test ON assignments(app) WHERE enabled=1;
        CREATE TABLE IF NOT EXISTS events (
            app TEXT, experiment TEXT, participant BLOB, arm INTEGER, flags INTEGER,
            PRIMARY KEY(app, experiment, participant)
        );
    """)
    return db


def slug(value):
    if not isinstance(value, str) or not re.fullmatch(SLUG, value):
        raise ValueError("Use lowercase letters, digits, hyphens or underscores.")
    return value


def update(db, body, now):
    if not isinstance(body, dict):
        raise ValueError("Expected a paywall configuration.")
    app, name = slug(body.get("app")), slug(body.get("experiment"))
    action = body.get("action")
    if action == "pause":
        db.execute("UPDATE assignments SET enabled=0 WHERE app=? AND experiment=?", (app, name))
        return
    if action == "create":
        variant, audience = body.get("variant"), body.get("audience")
        percent, days = body.get("percent"), body.get("days")
        if not isinstance(variant, str) or not re.fullmatch(r"[a-zA-Z][a-zA-Z0-9_]{0,31}", variant) or variant == "standard":
            raise ValueError("Choose a local alternative to the standard paywall.")
        if audience not in ("all", "new", "returning") or type(percent) is not int or not 1 <= percent <= 99:
            raise ValueError("Choose an audience and a split between 1 and 99%.")
        if type(days) is not int or not 1 <= days <= 90:
            raise ValueError("Choose a duration between 1 and 90 days.")
        if db.execute("SELECT 1 FROM tests WHERE experiment=?", (name,)).fetchone():
            raise ValueError("That name is taken. Reuse its settings or choose another name.")
        db.execute("INSERT INTO tests VALUES (?,?,?,?,?)", (name, variant, audience, percent, now + 86400 * days))
    elif action != "use":
        raise ValueError("Unknown action.")
    test = db.execute("SELECT variant FROM tests WHERE experiment=? AND expires>?", (name, now)).fetchone()
    if not test:
        raise ValueError("Choose an unexpired experiment.")
    if app == "pisti" and test["variant"] not in ("tables", "adFree"):
        raise ValueError("Pişti supports adFree and tables.")
    db.execute("UPDATE assignments SET enabled=0 WHERE app=?", (app,))
    db.execute("INSERT OR REPLACE INTO assignments VALUES (?,?,1)", (app, name))


def recommendation(arms, percent, expired, enabled):
    # Evaluate once at the planned end. Separate 99% Wilson intervals are conservative.
    if not expired:
        return "Collecting results until the end date." if enabled else "Paused. Resume to collect more views."
    a, b = arms
    if min(a["views"], b["views"]) < 100:
        return "Too few views. Aim for at least 100 per group."
    n, p = a["views"] + b["views"], percent / 100
    if abs(b["views"] - n * p) > 3.3 * math.sqrt(n * p * (1 - p)):
        return "Check exposure tracking. The split looks uneven."

    def interval(group):
        total, wins, z = group["views"], group["purchases"], 2.576
        center = wins + z*z/2
        half = z * math.sqrt(wins * (1 - wins / total) + z*z/4)
        return (center - half) / (total + z*z), (center + half) / (total + z*z)

    lo_a, hi_a = interval(a)
    lo_b, hi_b = interval(b)
    if lo_b > hi_a:
        return "Alternative leads. Check store receipts and refunds before rollout."
    if lo_a > hi_b:
        return "Standard leads. Keep the existing paywall."
    return "No clear difference. Keep the standard paywall."


def panel(state, body=None):
    now = int(time.time())
    with closing(database(state)) as db, db:
        if body is not None:
            db.execute("BEGIN IMMEDIATE")
            update(db, body, now)
        rows = []
        groups = {}
        for row in db.execute("""SELECT app, experiment, arm, count(*) AS views,
                sum((flags & 3)=3) AS checkouts, sum(flags=7) AS purchases
                FROM events WHERE (flags & 1)=1 GROUP BY app, experiment, arm"""):
            groups[row["app"], row["experiment"], row["arm"]] = {
                key: row[key] for key in ("views", "checkouts", "purchases")
            }
        for row in db.execute("""SELECT * FROM assignments JOIN tests USING(experiment)
                                 ORDER BY expires DESC, experiment, app"""):
            app, name = row["app"], row["experiment"]
            arms = [groups.get((app, name, arm), dict(views=0, checkouts=0, purchases=0)) for arm in (0, 1)]
            expired = row["expires"] <= now
            note = recommendation(arms, row["percent"], expired, row["enabled"])
            rows.append(dict(row, expired=expired, groups=arms, note=note))
        return {"trials": rows}


def endpoint(db, app, body):
    config = db.execute("""SELECT 1 AS version, experiment, variant, audience, percent, expires
        FROM assignments JOIN tests USING(experiment) WHERE app=? AND enabled=1 AND expires>?""",
        (app, int(time.time()))).fetchone()
    if not config:
        return None
    if body is None:
        return dict(config)
    data = json.loads(body)
    if not isinstance(data, dict) or data.get("experiment") != config["experiment"]:
        raise ValueError
    participant = data.get("participant")
    if not isinstance(participant, str) or not re.fullmatch(r"[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}", participant):
        raise ValueError
    flag = EVENT.get(str(data.get("event")))
    if not flag:
        raise ValueError
    key = hashlib.sha256(f"{app}/{config['experiment']}/{participant}".encode()).digest()
    arm = int(participant[:4], 16) * 100 < config["percent"] * 65536
    db.execute("""INSERT INTO events VALUES (?,?,?,?,?)
        ON CONFLICT(app,experiment,participant) DO UPDATE SET flags=flags|excluded.flags""",
        (app, config["experiment"], key, arm, flag))


def service(state):
    def handle(env, respond):
        route = re.fullmatch(r"/v1/(" + SLUG + ")", env["PATH_INFO"])
        method = env["REQUEST_METHOD"]
        headers = [("Cache-Control", "no-store"), ("Content-Type", "application/json")]
        if not route or method not in ("GET", "POST"):
            respond("404 Not Found", headers)
            return []
        try:
            body = None
            if method == "POST":
                size = int(env.get("CONTENT_LENGTH") or "0")
                if not 0 < size <= 512 or env.get("CONTENT_TYPE", "").split(";")[0] != "application/json":
                    raise ValueError
                body = env["wsgi.input"].read(size)
            with closing(database(state)) as db, db:
                if body is not None:
                    db.execute("BEGIN IMMEDIATE")
                result = endpoint(db, route[1], body)
        except ValueError:
            respond("400 Bad Request", headers)
            return []
        respond("200 OK" if result else "204 No Content", headers)
        return [json.dumps(result).encode()] if result else []
    return handle


if __name__ == "__main__":
    from wsgiref.simple_server import make_server
    state = Path(os.environ.get("PANEL_STATE_DIR", Path.home() / ".appgeapanel/state/revenuecat"))
    state.mkdir(parents=True, exist_ok=True)
    with make_server("127.0.0.1", int(os.environ.get("PORT", "8461")), service(state)) as server:
        server.serve_forever()
