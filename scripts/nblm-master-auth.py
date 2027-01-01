#!/usr/bin/env python3
"""Minimal gpsoauth bridge for Notebooks (secrets only via stdin/stdout JSON)."""
import json
import secrets
import sys
import gpsoauth
import requests

GMS_APP = "com.google.android.gms"
GMS_SIG = "38918a453d07199354f8b19af05ec6562ced5788"
WEBLOGIN_SERVICE = "weblogin:continue=https://notebook.google.com/"


def exchange(req: dict) -> dict:
    email = req["email"].strip()
    oauth_token = req["oauth_token"].strip()
    android_id = req.get("android_id") or secrets.token_hex(8)
    res = gpsoauth.exchange_token(email, oauth_token, android_id)
    token = res.get("Token")
    if not token:
        raise RuntimeError(res.get("Error") or "exchange_token failed")
    return {"email": email, "master_token": token, "android_id": android_id}


def mint(req: dict) -> dict:
    email = req["email"].strip()
    master_token = req["master_token"].strip()
    android_id = req["android_id"].strip()
    res = gpsoauth.perform_oauth(
        email,
        master_token,
        android_id,
        service=WEBLOGIN_SERVICE,
        app=GMS_APP,
        client_sig=GMS_SIG,
    )
    auth_url = res.get("Auth")
    if not auth_url or not auth_url.startswith("https://"):
        raise RuntimeError(res.get("Error") or "perform_oauth failed")
    s = requests.Session()
    r = s.get(auth_url, allow_redirects=True, timeout=30)
    r.raise_for_status()
    # Collect cookies relevant to google.com / notebook.google.com
    jar = {}
    for c in s.cookies:
        if c.domain.endswith("google.com") and c.value:
            jar[c.name] = c.value
    if "SID" not in jar:
        raise RuntimeError("minted session missing SID cookie")
    header = "; ".join(f"{k}={v}" for k, v in sorted(jar.items()))
    return {"cookie_header": header, "count": len(jar)}


def main() -> None:
    try:
        req = json.loads(sys.stdin.read())
        action = req.get("action")
        if action == "exchange":
            out = exchange(req)
        elif action == "mint":
            out = mint(req)
        else:
            raise RuntimeError("unknown action")
        sys.stdout.write(json.dumps({"ok": True, **out}))
    except Exception as e:
        sys.stdout.write(json.dumps({"ok": False, "error": str(e)}))
        sys.exit(1)


if __name__ == "__main__":
    main()
