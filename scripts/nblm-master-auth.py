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
# The second mint path (as in teng-lin/notebooklm-py): an OAuthLogin bearer token is
# turned into web cookies through uberauth and MergeSession.
BEARER_APP = "com.google.android.apps.chromecast.app"
BEARER_SIG = "24bb24c05e47e0aefa68a58a766179d9b613a600"
BEARER_SERVICE = "oauth2:https://www.google.com/accounts/OAuthLogin"


def exchange(req: dict) -> dict:
    email = req["email"].strip()
    oauth_token = req["oauth_token"].strip()
    android_id = req.get("android_id") or secrets.token_hex(8)
    res = gpsoauth.exchange_token(email, oauth_token, android_id)
    token = res.get("Token")
    if not token:
        raise RuntimeError(res.get("Error") or "exchange_token failed")
    return {"email": email, "master_token": token, "android_id": android_id}


def cookie_header(session: "requests.Session") -> dict:
    jar = {}
    for c in session.cookies:
        if c.domain.endswith("google.com") and c.value:
            jar[c.name] = c.value
    if "SID" not in jar:
        raise RuntimeError("minted session missing SID cookie")
    header = "; ".join(f"{k}={v}" for k, v in sorted(jar.items()))
    return {"cookie_header": header, "count": len(jar)}


def mint_weblogin(email: str, master_token: str, android_id: str) -> dict:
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
    return cookie_header(s)


def mint_merge_session(email: str, master_token: str, android_id: str) -> dict:
    res = gpsoauth.perform_oauth(
        email,
        master_token,
        android_id,
        service=BEARER_SERVICE,
        app=BEARER_APP,
        client_sig=BEARER_SIG,
    )
    bearer = res.get("Auth")
    if not bearer:
        raise RuntimeError(res.get("Error") or "perform_oauth failed")
    s = requests.Session()
    headers = {"Authorization": f"Bearer {bearer}"}
    r = s.get(
        "https://accounts.google.com/OAuthLogin",
        params={"source": "ChromiumBrowser", "issueuberauth": "1"},
        headers=headers,
        timeout=30,
    )
    uberauth = r.text.strip()
    if r.status_code != 200 or not uberauth or " " in uberauth:
        raise RuntimeError("OAuthLogin did not return an uberauth token")
    s.get(
        "https://accounts.google.com/MergeSession",
        params={"service": "mail", "continue": "https://www.google.com", "uberauth": uberauth},
        headers=headers,
        timeout=30,
    ).raise_for_status()
    return cookie_header(s)


def mint(req: dict) -> dict:
    args = (req["email"].strip(), req["master_token"].strip(), req["android_id"].strip())
    try:
        return mint_weblogin(*args)
    except Exception:
        return mint_merge_session(*args)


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
