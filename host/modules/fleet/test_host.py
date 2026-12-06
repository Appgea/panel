import json
import os
import subprocess
import sys
from pathlib import Path

HOST = Path(__file__).resolve().parent / "bin/host.py"


def _call(method: str, path: str, body: dict | None = None, env: dict | None = None):
    raw_in = json.dumps(body) if body is not None else ""
    r = subprocess.run(
        [sys.executable, str(HOST), method, path],
        input=raw_in.encode("utf-8"),
        capture_output=True,
        env=env,
        check=True,
    )
    head, payload = r.stdout.split(b"\n\n", 1)
    lines = head.decode("utf-8").splitlines()
    return int(lines[0]), lines[1], payload


def test_studio_shot_preflight_and_forms(tmp_path: Path):
    apps = tmp_path / "apps"
    app = apps / "DemoApp"
    (app / "fastlane/screenshots/en-US").mkdir(parents=True)
    (app / "fastlane/metadata/en-US").mkdir(parents=True)
    (app / "android/fastlane").mkdir(parents=True)
    (app / "fastlane/screenshots/en-US/01_paywall.png").write_bytes(b"\x89PNG\r\n\x1a\nfakepng")
    (app / "fastlane/metadata/en-US/privacy_url.txt").write_text("https://appgea.com/demo/privacy\n")
    (app / "fastlane/metadata/en-US/subtitle.txt").write_text("Short clean subtitle\n")
    (app / "android/fastlane/data_safety.csv").write_text("Deletion,yes,https://appgea.com/delete\n")
    (app / "pubspec.yaml").write_text("dependencies:\n  purchases_flutter: ^8.0.0\n")

    ops = tmp_path / "ops"
    (ops / "runbooks").mkdir(parents=True)
    (ops / "portfolio.yaml").write_text("apps:\n  demo:\n    name: Demo App\n    dir: DemoApp\n")
    # Reuse real ops runbooks for speedstats/preflight
    real_ops = Path.home() / ".appgeapanel/ops/runbooks"
    for name in ("speedstats.py", "preflight.py", "l10ncheck.py", "sglint.py"):
        (ops / "runbooks" / name).symlink_to(real_ops / name)

    env = os.environ.copy()
    env["FLEET_OPS"] = str(ops)
    env["APPGEA_APPS_ROOT"] = str(apps)
    env["PANEL_STATE_DIR"] = str(tmp_path / "state")

    st, ct, raw = _call("GET", "/studio?fresh=1", env=env)
    assert st == 200 and ct == "application/json"
    data = json.loads(raw)
    assert len(data["apps"]) == 1
    a = data["apps"][0]
    assert a["key"] == "demo"
    assert "Subscription" in a["pricing"]["tags"]
    assert a["hasForms"] is True
    assert len(a["shots"]) == 1

    # Serving shot works and path traversal is blocked
    st_s, ct_s, img = _call("GET", f"/shot?p={a['shots'][0]['rel']}", env=env)
    assert st_s == 200 and ct_s == "image/png" and img.startswith(b"\x89PNG")
    st_bad, _, _ = _call("GET", "/shot?p=../../etc/passwd", env=env)
    assert st_bad == 400

    # Preflight runs cleanly
    st_pf, _, raw_pf = _call("POST", "/preflight", {"key": "demo"}, env=env)
    assert st_pf == 200
    assert json.loads(raw_pf)["ok"] is True

    # Store forms draft reads CSV and privacy URL
    st_fm, _, raw_fm = _call("POST", "/forms", {"key": "demo"}, env=env)
    assert st_fm == 200
    fields = {r["field"] for r in json.loads(raw_fm)["rows"]}
    assert "Deletion" in fields and "Privacy Policy URL" in fields
