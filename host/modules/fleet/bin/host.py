#!/usr/bin/env python3
"""Fleet module host: one CGI-argv request per process. `GET /view` is what `fleet view` prints.

The fleet itself lives in ops (`runbooks/fleet.py`) and runs without Panel. This module only reads it,
so Panel holds no terminal and no memory per unit. `GET /design` is what `fleet map` prints, and
`GET /design/trust` is `fleet trust 7 --json`, kept in Panel's state for TRUST_HOURS because it reads
GitHub for about a minute: an old answer comes back at once while a new one is measured.

`GET /studio` returns Mac speed telemetry (`speedstats.py`) plus the portfolio paywall/pricing/form
matrix across apps. `GET /shot?p=...` serves a safe local app screenshot, `POST /preflight` runs
`preflight.py` + `sglint.py` for one app, and `POST /forms` drafts copy-ready store form answers."""
import csv
import json
import os
from pathlib import Path
import plistlib
import re
import shlex
import subprocess
import sys
import time
from urllib.parse import parse_qs, urlparse

TRUST_HOURS = 6
STUDIO_CACHE_S = 60
IMAGE_MIME = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp"}
SKIP_SHOT_DIRS = {".git", "node_modules", "build", ".dart_tool", "Pods", "target", ".gradle", "DerivedData"}


def ops_path():
    return Path(os.environ.get("FLEET_OPS") or
                Path(os.environ.get("PANEL_USER_HOME") or Path.home() / ".appgeapanel") / "ops")


def apps_root():
    return Path(os.environ.get("APPGEA_APPS_ROOT") or Path.home() / "Desktop/projects/appgea-apps").expanduser().resolve()


def state_path():
    return Path(os.environ.get("PANEL_STATE_DIR") or Path.home() / ".appgeapanel/state") / "fleet-design"


def respond(status, body):
    sys.stdout.buffer.write(("%d\napplication/json\n\n" % status).encode())
    sys.stdout.buffer.write(json.dumps(body, ensure_ascii=False).encode())


def respond_bytes(status, content_type, data):
    sys.stdout.buffer.write(("%d\n%s\n\n" % (status, content_type)).encode())
    sys.stdout.buffer.write(data)


def delivery_details(view):
    root = Path(os.environ.get("FLEET_STATE") or state_path().parent / "fleet")
    try:
        live = json.loads((root / "units.json").read_text())
    except (OSError, ValueError):
        live = {}
    for row in [*(view.get("units") or []), *(view.get("today") or [])]:
        uid = row.get("id") or row.get("unit") or ""
        if not re.fullmatch(r"[a-f0-9]{6}", uid):
            continue
        try:
            details = json.loads((root / "traces" / f"{uid}.json").read_text()).get("delivery", {})
        except (OSError, ValueError, AttributeError):
            details = {}
        if "id" in row:
            details.update(live.get(uid, {}).get("delivery", {}))
        if details:
            row["delivery"] = details
    return view


def fleet(*args, timeout=20):
    script = ops_path() / "runbooks/fleet.py"
    if not script.exists():
        return 200, {"error": f"{script} is missing"}
    name = " ".join(("fleet",) + args)
    native = Path.home() / ".local/libexec/ops/current/bin/opshook"
    command = [str(native), "fleet", *args] if args == ("view",) and os.access(native, os.X_OK) else [sys.executable, str(script), *args]
    env = dict(os.environ, OPSHOOK_PY=sys.executable, OPSHOOK_FLEET=str(script.resolve()))
    try:
        ran = subprocess.run(command, capture_output=True, text=True, timeout=timeout, env=env)
        data = json.loads(ran.stdout)
        return 200, delivery_details(data) if args == ("view",) and isinstance(data, dict) else data
    except subprocess.TimeoutExpired:
        return 200, {"error": f"`{name}` did not answer in {timeout} seconds"}
    except ValueError:
        return 200, {"error": (ran.stderr or ran.stdout).strip()[-300:] or f"`{name}` printed nothing"}


def trust():
    """The last measure, and a new one started in the background when it is older than TRUST_HOURS."""
    state = state_path()
    state.mkdir(parents=True, exist_ok=True)
    saved, running = state / "trust.json", state / "trust.running"
    try:
        last = json.loads(saved.read_text())
    except (OSError, ValueError):
        last = None
    failed = state / "trust.err"
    fresh = last and time.time() - saved.stat().st_mtime < TRUST_HOURS * 3600
    if running.exists() and time.time() - running.stat().st_mtime >= 600:
        running.unlink(missing_ok=True)
    gave_up = failed.exists() and failed.stat().st_size and time.time() - failed.stat().st_mtime < 600
    busy = running.exists()
    if not fresh and not busy and not gave_up:
        try:
            os.close(os.open(running, os.O_CREAT | os.O_EXCL | os.O_WRONLY))
        except FileExistsError:
            busy = True
        else:
            q = {k: shlex.quote(str(v)) for k, v in
                 {"py": sys.executable, "script": ops_path() / "runbooks/fleet.py", "out": saved, "err": failed,
                  "run": running}.items()}
            job = (f"new={q['out']}.$$; {q['py']} {q['script']} trust 7 --json > \"$new\" 2> {q['err']} "
                   f"&& mv \"$new\" {q['out']} && : > {q['err']}; rm -f \"$new\" {q['run']}")
            subprocess.Popen(["/bin/sh", "-c", job], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL, start_new_session=True)
            busy = True
    if not last:
        if gave_up and not busy:
            return 200, {"error": failed.read_text().strip()[-300:] or "`fleet trust` failed"}
        return 200, {"pending": True}
    made = time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime(saved.stat().st_mtime))
    return 200, {**last, "made": made}


def _read_portfolio():
    pf = ops_path() / "portfolio.yaml"
    if not pf.is_file():
        return []
    entries = []
    cur = None
    for raw in pf.read_text(encoding="utf-8", errors="ignore").splitlines():
        m = re.match(r"^  ([A-Za-z0-9_-]+):\s*(\{.*)?$", raw)
        if m:
            if cur:
                entries.append(cur)
            key = m.group(1)
            cur = {"key": key, "name": key, "dir": key, "kind": "app"}
            inline = m.group(2) or ""
            for field in ("name", "dir", "type", "kind", "status"):
                fm = re.search(rf"\b{field}:\s*['\"]?([^,'\"}}#]+)", inline)
                if fm:
                    cur[field] = fm.group(1).strip()
            continue
        if cur and raw.startswith("    "):
            fm = re.match(r"^\s+([a-zA-Z0-9_]+):\s*['\"]?([^'\"#\n]+)", raw)
            if fm:
                cur[fm.group(1)] = fm.group(2).strip()
    if cur:
        entries.append(cur)
    return entries


def _scan_pricing(repo: Path):
    prices = []
    has_trial = False
    has_sub = False
    has_iap = False
    has_ads = False
    # Check StoreKit files
    for sk in list(repo.glob("*.storekit")) + list(repo.glob("*/*.storekit")) + list(repo.glob("*/*/*.storekit")):
        try:
            d = json.loads(sk.read_text(encoding="utf-8", errors="ignore"))
        except (OSError, ValueError):
            continue
        for grp in d.get("subscriptionGroups") or []:
            for sub in grp.get("subscriptions") or []:
                has_sub = True
                if sub.get("introductoryOffer"):
                    has_trial = True
                p = sub.get("displayPrice")
                if p:
                    prices.append(str(p))
        for prod in d.get("products") or []:
            has_iap = True
            p = prod.get("displayPrice")
            if p:
                prices.append(str(p))
    # Check world_prices.json
    for wp in (repo / "fastlane/world_prices.json", repo / "ios/fastlane/world_prices.json"):
        if wp.is_file():
            try:
                d = json.loads(wp.read_text(encoding="utf-8", errors="ignore"))
                txt = json.dumps(d)
                if "trial" in txt.lower():
                    has_trial = True
                for m in re.findall(r"\$\d+(?:\.\d{2})?", txt):
                    prices.append(m)
            except (OSError, ValueError):
                pass
    # Quick SDK detection in manifests
    for mf in (repo / "pubspec.yaml", repo / "package.json", repo / "ios/project.yml", repo / "project.yml"):
        if not mf.is_file():
            continue
        txt = mf.read_text(encoding="utf-8", errors="ignore").lower()
        if "revenuecat" in txt or "purchases_flutter" in txt or "purchases" in txt:
            has_sub = True
        if "admob" in txt or "google_mobile_ads" in txt or "googlemobileads" in txt:
            has_ads = True
    uniq = sorted(set(prices))[:4]
    tags = []
    if has_sub:
        tags.append("Subscription")
    if has_trial:
        tags.append("Trial")
    if has_iap:
        tags.append("IAP")
    if has_ads:
        tags.append("Ads")
    return {"tags": tags, "prices": uniq, "monetized": bool(tags or uniq)}


def _find_shots(repo: Path, root: Path):
    shots = []
    search_dirs = [
        repo / "fastlane/screenshots",
        repo / "ios/fastlane/screenshots",
        repo / "android/fastlane/metadata/android",
        repo / "docs/art-direction",
    ]
    candidates = []
    for sd in search_dirs:
        if not sd.is_dir():
            continue
        for p in sorted(sd.rglob("*")):
            if not p.is_file() or p.suffix.lower() not in IMAGE_MIME:
                continue
            if any(part in SKIP_SHOT_DIRS for part in p.parts):
                continue
            low = p.name.lower()
            score = 0
            if "paywall" in low or "pro" in low or "sub" in low:
                score = 3
            elif "onboard" in low or "welcome" in low or "01" in low or "1_" in low:
                score = 2
            elif "en-us" in str(p).lower() or "en_us" in str(p).lower():
                score = 1
            candidates.append((score, p))
    candidates.sort(key=lambda item: (-item[0], str(item[1])))
    seen_names = set()
    for _, p in candidates:
        if p.name in seen_names:
            continue
        seen_names.add(p.name)
        try:
            rel = str(p.resolve().relative_to(root))
        except ValueError:
            continue
        shots.append({"rel": rel, "label": p.stem.replace("_", " ").replace("-", " ")[:32]})
        if len(shots) >= 3:
            break
    return shots


def _find_reference(repo: Path):
    ad = repo / "docs/art-direction"
    if not ad.is_dir():
        return ""
    for p in sorted(ad.glob("*reference*")):
        if p.is_file():
            return str(p)
    return ""


def _has_forms(repo: Path):
    return any(
        p.is_file()
        for p in (
            repo / "android/fastlane/data_safety.csv",
            repo / "fastlane/app_privacy_details.json",
            repo / "ios/fastlane/app_privacy_details.json",
        )
    )


def _speed_data():
    script = ops_path() / "runbooks/speedstats.py"
    if not script.is_file():
        return {"error": "speedstats.py missing"}
    try:
        r = subprocess.run([sys.executable, str(script), "--json"], capture_output=True, text=True, timeout=10)
        data = json.loads(r.stdout or "{}")
    except (OSError, subprocess.SubprocessError, ValueError):
        data = {}
    disk_file = Path(os.environ.get("PANEL_USER_HOME") or Path.home() / ".appgeapanel") / "state/disk.json"
    if disk_file.is_file():
        try:
            dj = json.loads(disk_file.read_text(encoding="utf-8"))
            data["floor_gb"] = dj.get("floor_gb", 60)
            data["pressure"] = bool(dj.get("pressure", False))
            data["checked_at"] = dj.get("checked_at", "")
        except (OSError, ValueError):
            pass
    return data


def studio(fresh=False):
    state = state_path()
    state.mkdir(parents=True, exist_ok=True)
    cache = state / "studio.json"
    if not fresh and cache.is_file() and time.time() - cache.stat().st_mtime < STUDIO_CACHE_S:
        try:
            cached = json.loads(cache.read_text(encoding="utf-8"))
            cached["speed"] = _speed_data()
            return 200, cached
        except (OSError, ValueError):
            pass

    root = apps_root()
    apps_out = []
    for entry in _read_portfolio():
        if entry.get("type") in ("tool", "channel", "infra") or entry.get("kind") in ("tool", "channel", "infra"):
            continue
        repo = (root / entry["dir"]).resolve()
        if not repo.is_dir() or not str(repo).startswith(str(root)):
            continue
        pricing = _scan_pricing(repo)
        apps_out.append({
            "key": entry["key"],
            "name": entry.get("name") or entry["key"],
            "path": str(repo),
            "pricing": pricing,
            "shots": _find_shots(repo, root),
            "reference": _find_reference(repo),
            "hasForms": _has_forms(repo),
        })
    apps_out.sort(key=lambda a: (not a["pricing"]["monetized"], not bool(a["shots"]), a["name"].lower()))
    payload = {
        "speed": _speed_data(),
        "apps": apps_out,
        "generatedAt": time.strftime("%H:%M:%S"),
    }
    try:
        cache.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
    except OSError:
        pass
    return 200, payload


def serve_shot(query):
    rel = (query.get("p") or [""])[0].strip()
    if not rel or ".." in Path(rel).parts:
        return respond(400, {"error": "invalid screenshot path"})
    root = apps_root()
    target = (root / rel).resolve()
    if not str(target).startswith(str(root) + os.sep) or not target.is_file():
        return respond(404, {"error": "screenshot not found"})
    mime = IMAGE_MIME.get(target.suffix.lower())
    if not mime:
        return respond(400, {"error": "unsupported image type"})
    return respond_bytes(200, mime, target.read_bytes())


def _resolve_repo(payload):
    raw_path = str(payload.get("path") or "").strip()
    key = str(payload.get("key") or "").strip()
    root = apps_root()
    if raw_path:
        p = Path(raw_path).expanduser().resolve()
        if str(p).startswith(str(root)) and p.is_dir():
            return p
    if key:
        for e in _read_portfolio():
            if e["key"] == key:
                p = (root / e["dir"]).resolve()
                if str(p).startswith(str(root)) and p.is_dir():
                    return p
    return None


def run_preflight(payload):
    repo = _resolve_repo(payload)
    if not repo:
        return 400, {"error": "unknown app repo"}
    issues = []
    warnings = []
    l10n_checked = 0
    pf = ops_path() / "runbooks/preflight.py"
    if pf.is_file():
        r = subprocess.run([sys.executable, str(pf), str(repo), "--json"], capture_output=True, text=True, timeout=20)
        try:
            d = json.loads(r.stdout or "{}")
            l10n_checked = int(d.get("l10n_checked") or 0)
            issues.extend(d.get("issues") or [])
            warnings.extend(d.get("warnings") or [])
        except ValueError:
            issues.append({"kind": "preflight-error", "file": ".", "msg": (r.stderr or r.stdout).strip()[:160]})
    sg = ops_path() / "runbooks/sglint.py"
    if sg.is_file():
        r = subprocess.run([sys.executable, str(sg), str(repo), "--json"], capture_output=True, text=True, timeout=20)
        try:
            d = json.loads(r.stdout or "{}")
            for f in (d.get("findings") or [])[:25]:
                issues.append({
                    "kind": f.get("rule") or "sglint",
                    "file": f"{f.get('file', '.')}:{f.get('line', 0)}",
                    "msg": f.get("msg") or "",
                })
        except ValueError:
            pass
    return 200, {
        "ok": len(issues) == 0,
        "l10nChecked": l10n_checked,
        "issues": issues,
        "warnings": warnings,
    }


def draft_forms(payload):
    repo = _resolve_repo(payload)
    if not repo:
        return 400, {"error": "unknown app repo"}
    rows = []
    # 1. Play Data Safety CSV
    ds = repo / "android/fastlane/data_safety.csv"
    if ds.is_file():
        try:
            with ds.open(encoding="utf-8", errors="ignore") as f:
                for rec in csv.reader(f):
                    if len(rec) >= 2 and rec[0].strip():
                        rows.append({"store": "Google Play", "field": rec[0].strip(), "value": ", ".join(c.strip() for c in rec[1:] if c.strip()), "source": "android/fastlane/data_safety.csv"})
        except OSError:
            pass
    # 2. Apple App Privacy JSON
    for ap in (repo / "fastlane/app_privacy_details.json", repo / "ios/fastlane/app_privacy_details.json"):
        if ap.is_file():
            try:
                data = json.loads(ap.read_text(encoding="utf-8", errors="ignore"))
                if isinstance(data, dict):
                    for k, v in list(data.items())[:25]:
                        rows.append({"store": "App Store", "field": str(k), "value": json.dumps(v, ensure_ascii=False)[:140] if not isinstance(v, str) else v, "source": str(ap.relative_to(repo))})
            except (OSError, ValueError):
                pass
    # 3. Privacy & Support URLs from metadata
    for meta in (repo / "fastlane/metadata/en-US", repo / "ios/fastlane/metadata/en-US"):
        for fname, label in (("privacy_url.txt", "Privacy Policy URL"), ("support_url.txt", "Support URL"), ("marketing_url.txt", "Marketing URL")):
            p = meta / fname
            if p.is_file():
                val = p.read_text(encoding="utf-8", errors="ignore").strip()
                if val:
                    rows.append({"store": "App Store", "field": label, "value": val, "source": str(p.relative_to(repo))})
    # 4. iOS Info.plist permission usage strings
    for pl in list(repo.glob("ios/*/Info.plist")) + list(repo.glob("*/Info.plist")):
        if not pl.is_file():
            continue
        try:
            d = plistlib.loads(pl.read_bytes())
        except Exception:
            continue
        for k, v in d.items():
            if k.endswith("UsageDescription") and isinstance(v, str):
                rows.append({"store": "iOS Info.plist", "field": k, "value": v, "source": str(pl.relative_to(repo))})
        break
    return 200, {"app": repo.name, "rows": rows}


def main():
    if len(sys.argv) < 3:
        return respond(400, {"error": "usage: host.py METHOD PATH"})
    method = sys.argv[1].upper()
    parsed = urlparse(sys.argv[2])
    path = parsed.path
    query = parse_qs(parsed.query)
    if method == "GET" and path == "/view":
        return respond(*fleet("view"))
    if method == "GET" and path == "/changes":
        return respond(*fleet("changes"))
    if method == "GET" and path == "/design":
        return respond(*fleet("map"))
    if method == "GET" and path == "/design/trust":
        return respond(*trust())
    if method == "GET" and path == "/studio":
        fresh = (query.get("fresh") or ["0"])[0] == "1"
        return respond(*studio(fresh=fresh))
    if method == "GET" and path == "/shot":
        return serve_shot(query)
    if method == "POST" and path in ("/preflight", "/forms"):
        raw = sys.stdin.read()
        try:
            body = json.loads(raw) if raw.strip() else {}
        except ValueError:
            return respond(400, {"error": "invalid json"})
        return respond(*(run_preflight(body) if path == "/preflight" else draft_forms(body)))
    respond(404, {"error": f"no route {method} {path}"})


if __name__ == "__main__":
    main()
