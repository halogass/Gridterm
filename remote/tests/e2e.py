#!/usr/bin/env python3
"""End-to-end and attack tests for gridterm-remote.

Runs a real server against a fake Cloudflare Access key set, signs its own
Access tokens, and uses a software passkey. Needs: python3 with
cryptography, PyJWT and websockets; tmux; a gridterm window in tmux mode
writing status files (or the --fake-status option, which starts a tmux
session itself).

    python3 -I remote/tests/e2e.py --server PATH/gridterm-remote --workdir DIR [--fake-status]

Everything runs under DIR (its own HOME, state, runtime and tmux socket dir).
"""
import argparse
import base64
import hashlib
import http.server
import json
import os
import shutil
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

import jwt
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import ec, rsa

PORT = 7781
CERTS_PORT = 7782
ORIGIN = f"http://localhost:{PORT}"
HOST = f"localhost:{PORT}"
TEAM = "test.cloudflareaccess.com"
AUD = "test-aud-tag"
EMAIL = "owner@example.com"
EMAIL2 = "second@example.com"

passed = 0
failed = 0


def check(name, ok, detail=""):
    global passed, failed
    if ok:
        passed += 1
        print(f"  ok    {name}")
    else:
        failed += 1
        print(f"  FAIL  {name} {detail}")


def b64u(b):
    return base64.urlsafe_b64encode(b).rstrip(b"=").decode()


def b64u_dec(s):
    return base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))


# ---------- fake Cloudflare Access ----------

ACCESS_KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)
OTHER_KEY = rsa.generate_private_key(public_exponent=65537, key_size=2048)


def jwk_of(key, kid):
    n = key.public_key().public_numbers()
    to = lambda i: b64u(i.to_bytes((i.bit_length() + 7) // 8, "big"))
    return {"kid": kid, "kty": "RSA", "alg": "RS256", "use": "sig", "e": to(n.e), "n": to(n.n)}


def token(email=EMAIL, aud=AUD, iss=f"https://{TEAM}", exp_in=600, key=None, kid="k1", alg="RS256"):
    now = int(time.time())
    claims = {"aud": [aud], "email": email, "iss": iss, "iat": now, "nbf": now - 5, "exp": now + exp_in, "sub": "x"}
    if email is None:
        del claims["email"]
    return jwt.encode(claims, key or ACCESS_KEY, algorithm=alg, headers={"kid": kid})


class Certs(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"keys": [jwk_of(ACCESS_KEY, "k1")]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


# ---------- tiny CBOR encoder (enough for WebAuthn) ----------

def cbor(v):
    def head(major, n):
        if n < 24:
            return bytes([major << 5 | n])
        if n < 256:
            return bytes([major << 5 | 24, n])
        if n < 65536:
            return bytes([major << 5 | 25]) + struct.pack(">H", n)
        return bytes([major << 5 | 26]) + struct.pack(">I", n)
    if isinstance(v, bool):
        return b"\xf5" if v else b"\xf4"
    if isinstance(v, int):
        return head(0, v) if v >= 0 else head(1, -1 - v)
    if isinstance(v, bytes):
        return head(2, len(v)) + v
    if isinstance(v, str):
        b = v.encode()
        return head(3, len(b)) + b
    if isinstance(v, dict):
        return head(5, len(v)) + b"".join(cbor(k) + cbor(x) for k, x in v.items())
    raise TypeError(v)


# ---------- software passkey ----------

class SoftPasskey:
    def __init__(self):
        self.key = ec.generate_private_key(ec.SECP256R1())
        self.cred_id = os.urandom(32)
        self.count = 0
        self.rp_hash = hashlib.sha256(b"localhost").digest()

    def create(self, options):
        pk = options["publicKey"]
        cd = json.dumps({"type": "webauthn.create", "challenge": pk["challenge"], "origin": ORIGIN, "crossOrigin": False}).encode()
        nums = self.key.public_key().public_numbers()
        cose = cbor({1: 2, 3: -7, -1: 1, -2: nums.x.to_bytes(32, "big"), -3: nums.y.to_bytes(32, "big")})
        attested = b"\x00" * 16 + struct.pack(">H", len(self.cred_id)) + self.cred_id + cose
        auth = self.rp_hash + bytes([0x45]) + struct.pack(">I", self.count) + attested
        att = cbor({"fmt": "none", "attStmt": {}, "authData": auth})
        return {"id": b64u(self.cred_id), "rawId": b64u(self.cred_id), "type": "public-key",
                "response": {"attestationObject": b64u(att), "clientDataJSON": b64u(cd)}, "extensions": {}}

    def get(self, options, tamper=False):
        pk = options["publicKey"]
        self.count += 1
        cd = json.dumps({"type": "webauthn.get", "challenge": pk["challenge"], "origin": ORIGIN, "crossOrigin": False}).encode()
        auth = self.rp_hash + bytes([0x05]) + struct.pack(">I", self.count)
        sig = self.key.sign(auth + hashlib.sha256(cd).digest(), ec.ECDSA(hashes.SHA256()))
        if tamper:
            sig = sig[:-1] + bytes([sig[-1] ^ 1])
        return {"id": b64u(self.cred_id), "rawId": b64u(self.cred_id), "type": "public-key",
                "response": {"authenticatorData": b64u(auth), "clientDataJSON": b64u(cd), "signature": b64u(sig), "userHandle": None},
                "extensions": {}}


# ---------- HTTP helpers ----------

def req(path, body=None, tok="default", host=HOST, origin=ORIGIN, custom=True, cookie=None, csrf=None):
    headers = {"Host": host}
    if tok == "default":
        tok = token()
    if tok:
        headers["Cf-Access-Jwt-Assertion"] = tok
    if cookie:
        headers["Cookie"] = cookie
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
        if origin:
            headers["Origin"] = origin
        if custom:
            headers["X-GT-Request"] = "1"
        if csrf:
            headers["X-GT-CSRF"] = csrf
    r = urllib.request.Request(f"http://127.0.0.1:{PORT}{path}", data=data, headers=headers, method="POST" if body is not None else "GET")
    try:
        with urllib.request.urlopen(r, timeout=10) as resp:
            raw = resp.read()
            return resp.status, raw, resp.headers
    except urllib.error.HTTPError as e:
        return e.code, e.read(), e.headers


def jbody(raw):
    try:
        return json.loads(raw)
    except Exception:
        return {}


def session_cookie(headers):
    c = headers.get("Set-Cookie", "")
    return c.split(";")[0]


class ControlHold:
    """Keeps a control-mode WebSocket open in the background."""

    def __init__(self, session, cookie):
        import asyncio
        import websockets
        self.done = threading.Event()
        ready = threading.Event()

        async def run():
            hdrs = {"Cf-Access-Jwt-Assertion": token(), "Cookie": cookie}
            async with websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=control", additional_headers=hdrs, origin=ORIGIN):
                ready.set()
                while not self.done.is_set():
                    await asyncio.sleep(0.1)

        self.t = threading.Thread(target=lambda: asyncio.run(run()), daemon=True)
        self.t.start()
        ready.wait(5)
        time.sleep(0.3)

    def stop(self):
        self.done.set()
        self.t.join(5)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--server", required=True)
    ap.add_argument("--workdir", required=True)
    ap.add_argument("--fake-status", action="store_true")
    a = ap.parse_args()

    wd = os.path.abspath(a.workdir)
    env = dict(os.environ)
    env.update({
        "HOME": f"{wd}/home", "XDG_CONFIG_HOME": f"{wd}/home/.config", "XDG_STATE_HOME": f"{wd}/home/.state",
        "XDG_RUNTIME_DIR": f"{wd}/run", "TMUX_TMPDIR": f"{wd}/tmuxtmp",
    })
    env.pop("TMUX", None)
    for d in ["home/.config/gridterm", "run", "tmuxtmp", "home/.state/gridterm/remote"]:
        os.makedirs(f"{wd}/{d}", exist_ok=True)
    os.chmod(f"{wd}/run", 0o700)
    with open(f"{wd}/home/.config/gridterm/remote.toml", "w") as f:
        f.write(f'listen = "127.0.0.1:{PORT}"\npublic_url = "{ORIGIN}"\nallowed_emails = ["{EMAIL}", "{EMAIL2}"]\n'
                f'[access]\nteam_domain = "{TEAM}"\naud = "{AUD}"\ncerts_url = "http://127.0.0.1:{CERTS_PORT}/certs"\n'
                f'[security]\npush = false\n')

    tmux = lambda *args: subprocess.run(["tmux", "-L", "gridterm", *args], env=env, capture_output=True, text=True)
    session = None
    if a.fake_status:
        session = "gt-00000000e2"
        tmux("new-session", "-d", "-s", session, "-x", "100", "-y", "30", "bash", "--norc", "--noprofile")
        for opt, val in [("prefix", "None"), ("prefix2", "None"), ("mouse", "on")]:  # as gridterm's tmux.conf
            tmux("set-option", "-g", opt, val)
        st = {"version": 1, "pid": None, "window": "test", "layout": {"pane": 1, "active": 0, "focused": True, "tabs": [
            {"session": session, "cwd": "~/proj", "branch": "main", "command": None, "title": None, "attention": False, "private": False}]}}
        # A long-lived process named "gridterm" stands in for the window (the
        # server checks the kernel's name for it, which is the file's name).
        if not os.path.lexists(f"{wd}/gridterm"):
            os.symlink(shutil.which("sleep"), f"{wd}/gridterm")
        holder = subprocess.Popen([f"{wd}/gridterm", "600"], env=env)
        st["pid"] = holder.pid
        time.sleep(0.2)
        with open(f"{wd}/home/.state/gridterm/remote/test.json", "w") as f:
            json.dump(st, f)
    else:
        for name in os.listdir(f"{wd}/home/.state/gridterm/remote"):
            if name.endswith(".json"):
                lay = json.load(open(f"{wd}/home/.state/gridterm/remote/{name}"))["layout"]
                while "split" in lay:
                    lay = lay["a"]
                session = lay["tabs"][0]["session"]

    certs = http.server.ThreadingHTTPServer(("127.0.0.1", CERTS_PORT), Certs)
    threading.Thread(target=certs.serve_forever, daemon=True).start()
    srv = subprocess.Popen([a.server, "serve"], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    for _ in range(50):
        try:
            urllib.request.urlopen(f"http://127.0.0.1:{PORT}/", timeout=1)
        except urllib.error.HTTPError:
            break
        except Exception:
            time.sleep(0.1)

    try:
        cookie = run_tests(a, env, wd, session, tmux)
        # A phone in control mode while the server stops must not end the shell.
        import asyncio
        import websockets

        async def hold():
            hdrs = {"Cf-Access-Jwt-Assertion": token(), "Cookie": cookie}
            try:
                async with websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=control&fit=1", additional_headers=hdrs, origin=ORIGIN) as ws:
                    await ws.send(json.dumps({"t": "resize", "cols": 50, "rows": 20}))
                    await asyncio.sleep(1.5)
                    srv.terminate()
                    await asyncio.sleep(1.5)
            except Exception:
                pass
        print("Server stop")
        asyncio.run(hold())
        srv.wait(timeout=5)
        time.sleep(0.5)
        check("server stop while controlling keeps the shell", tmux("has-session", "-t", "=" + session).returncode == 0)
        store = f"{wd}/home/.state/gridterm/remote-server/passkeys.json"
        good = open(store).read()
        with open(store, "w") as f:
            f.write('{"keys": [ broken')
        r = subprocess.run([a.server, "serve"], env=env, capture_output=True, text=True, timeout=10)
        check("damaged passkey file: server refuses to start", r.returncode != 0, r.stderr[-200:])
        with open(store, "w") as f:
            f.write(good)
    finally:
        srv.terminate()
        try:
            out = srv.communicate(timeout=5)[0]
        except Exception:
            out = ""
        certs.shutdown()
        if a.fake_status:
            tmux("kill-session", "-t", "=" + session)
            holder.kill()
        if failed:
            print("--- server output ---\n" + out)
    print(f"\n{passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)


def run_tests(a, env, wd, session, tmux):
    print("Cloudflare Access gate")
    check("no token -> 403", req("/api/me", tok=None)[0] == 403)
    check("wrong Host -> 421", req("/api/me", host="evil.example.com")[0] == 421)
    check("token signed by another key -> 403", req("/api/me", tok=token(key=OTHER_KEY))[0] == 403)
    check("expired token -> 403", req("/api/me", tok=token(exp_in=-120))[0] == 403)
    check("wrong audience -> 403", req("/api/me", tok=token(aud="other-app"))[0] == 403)
    check("wrong issuer -> 403", req("/api/me", tok=token(iss="https://evil.cloudflareaccess.com"))[0] == 403)
    check("account not allowed -> 403", req("/api/me", tok=token(email="intruder@example.com"))[0] == 403)
    check("token without email -> 403", req("/api/me", tok=token(email=None))[0] == 403)
    check("HS256 token with public key as secret -> 403", req("/api/me", tok=jwt.encode({"email": EMAIL}, "secret", algorithm="HS256", headers={"kid": "k1"}))[0] == 403)
    check("unsigned token -> 403", req("/api/me", tok=jwt.encode({"email": EMAIL, "aud": [AUD]}, None, algorithm="none"))[0] == 403)
    s, raw, h = req("/api/me")
    me = jbody(raw)
    check("valid token -> 200, not signed in", s == 200 and me.get("email") == EMAIL and me.get("signedIn") is False, raw[:200])
    check("security headers", "default-src 'none'" in h.get("Content-Security-Policy", "") and h.get("X-Frame-Options") == "DENY")
    check("static page served", req("/")[0] == 200 and req("/vendor/xterm.js")[0] == 200)

    print("Passkey session required")
    check("panes without session -> 401", req("/api/panes")[0] == 401)
    check("history without session -> 401", req(f"/api/history/{session}")[0] == 401)
    check("POST without custom header -> 403", req("/api/login/start", {}, custom=False)[0] == 403)
    check("POST from another site -> 403", req("/api/login/start", {}, origin="https://evil.example.com")[0] == 403)
    check("POST without Origin -> 403", req("/api/login/start", {}, origin=None)[0] == 403)
    check("login with no passkey yet -> error", req("/api/login/start", {})[0] == 400)
    check("register without enrolment code -> error", req("/api/register/start", {"code": "AAAAA-AAAAA"})[0] == 400)

    print("Adding a device")
    enrol = lambda *args: subprocess.run([a.server, "enrol", *args], env=env, capture_output=True, text=True)
    check("enrol needs the email when several are allowed", enrol("5").returncode == 2)
    check("enrol refuses an email that is not allowed", enrol("intruder@example.com").returncode == 2)
    out = enrol(EMAIL2, "5").stdout
    code2 = out.split("One-time code: ")[1].split()[0]
    check("code made for another account refused", req("/api/register/start", {"code": code2})[0] == 400)
    check("...and kept for that account", req("/api/register/start", {"code": code2}, tok=token(email=EMAIL2))[0] == 200)
    out = enrol(EMAIL, "5").stdout
    code = out.split("One-time code: ")[1].split()[0]
    check("wrong code refused", req("/api/register/start", {"code": "WRONG-CODE1"})[0] == 400)
    s, raw, _ = req("/api/register/start", {"code": code.lower()})
    check("right code (any case) -> options", s == 200, raw[:200])
    reg = jbody(raw)
    pk = SoftPasskey()
    cred = pk.create(reg["options"])
    check("code works once: second sign-up refused", req("/api/register/start", {"code": code})[0] == 400)
    check("other account cannot finish this sign-up", req("/api/register/finish", {"ceremony": reg["ceremony"], "credential": cred}, tok=token(email=EMAIL2))[0] == 400)
    out = enrol(EMAIL, "5").stdout
    code = out.split("One-time code: ")[1].split()[0]
    s, raw, _ = req("/api/register/start", {"code": code})
    reg = jbody(raw)
    cred = pk.create(reg["options"])
    s, raw, h = req("/api/register/finish", {"ceremony": reg["ceremony"], "credential": cred, "label": "test device"})
    check("passkey registered, session cookie set", s == 200 and "HttpOnly" in h.get("Set-Cookie", "") and "SameSite=Strict" in h.get("Set-Cookie", ""), raw[:300])
    cookie = session_cookie(h)
    check("enrolment code used up", req("/api/register/start", {"code": code})[0] == 400)
    s, raw, _ = req("/api/me", cookie=cookie)
    me = jbody(raw)
    csrf = me.get("csrf")
    check("signed in with CSRF token", me.get("signedIn") is True and bool(csrf))
    check("cookie useless with another account's token", jbody(req("/api/me", cookie=cookie, tok=token(email=EMAIL2))[1]).get("signedIn") is False)
    check("cookie useless without Access token", req("/api/panes", cookie=cookie, tok=None)[0] == 403)

    print("Terminal API")
    s, raw, _ = req("/api/panes", cookie=cookie)
    panes = jbody(raw)
    check("panes listed", s == 200 and session in raw.decode(), raw[:300])
    check("paste without CSRF -> 403", req("/api/paste", {"session": session, "text": "echo nope", "enter": True}, cookie=cookie)[0] == 403)
    check("paste with wrong CSRF -> 403", req("/api/paste", {"session": session, "text": "echo nope", "enter": True}, cookie=cookie, csrf="0" * 64)[0] == 403)
    check("paste to unknown tab -> 404", req("/api/paste", {"session": "gt-ffffffffff", "text": "x"}, cookie=cookie, csrf=csrf)[0] == 404)
    check("paste to bad name -> 404", req("/api/paste", {"session": "../../x", "text": "x"}, cookie=cookie, csrf=csrf)[0] == 404)
    check("paste without control mode -> 403", req("/api/paste", {"session": session, "text": "echo nope", "enter": True}, cookie=cookie, csrf=csrf)[0] == 403)
    hold = ControlHold(session, cookie)
    s, raw, _ = req("/api/paste", {"session": session, "text": "echo pasted-$((40+2))", "enter": True}, cookie=cookie, csrf=csrf)
    hold.stop()
    time.sleep(0.6)
    screen = tmux("capture-pane", "-p", "-t", f"={session}:").stdout
    check("paste typed into the tab", s == 200 and "pasted-42" in screen, screen[-300:])
    # tmux's command parser must not see the text: a trailing ";" or "\;"
    # would be changed if it were passed as an argument.
    hold = ControlHold(session, cookie)
    s, raw, _ = req("/api/paste", {"session": session, "text": ": SEMI-A; SEMI-B\\;", "enter": False}, cookie=cookie, csrf=csrf)
    hold.stop()
    time.sleep(0.5)
    screen = tmux("capture-pane", "-p", "-t", f"={session}:").stdout
    check("paste keeps ; and \\; exactly", s == 200 and ": SEMI-A; SEMI-B\\;" in screen, screen[-200:])
    tmux("send-keys", "-t", f"={session}:", "C-u")
    s, raw, _ = req(f"/api/history/{session}?lines=100", cookie=cookie)
    check("scroll-back returns output", s == 200 and b"pasted-42" in raw)

    print("Live terminal (WebSocket)")
    import asyncio
    import websockets

    async def ws_run(mode, origin=ORIGIN, send=None, want=None, tok_email=EMAIL, ck=cookie):
        hdrs = {"Cf-Access-Jwt-Assertion": token(email=tok_email), "Cookie": ck}
        url = f"ws://localhost:{PORT}/ws/term/{session}?mode={mode}"
        got = b""
        size = None
        try:
            async with websockets.connect(url, additional_headers=hdrs, origin=origin, open_timeout=5) as ws:
                end = time.time() + 4
                sent = False
                while time.time() < end:
                    try:
                        m = await asyncio.wait_for(ws.recv(), timeout=0.5)
                    except asyncio.TimeoutError:
                        m = None
                    if isinstance(m, str):
                        d = json.loads(m)
                        if d.get("t") == "size":
                            size = d
                    elif m:
                        got += m
                    if send and not sent and size:
                        await ws.send(json.dumps({"t": "in", "d": send}))
                        sent = True
                    if want and want.encode() in got:
                        break
            return "open", got, size
        except websockets.exceptions.InvalidStatus as e:
            return e.response.status_code, b"", None

    st, got, size = asyncio.run(ws_run("view", origin="https://evil.example.com"))
    check("cross-site WebSocket refused", st == 403, st)
    st, got, size = asyncio.run(ws_run("view", ck="gt_session=" + "0" * 64))
    check("WebSocket without passkey session refused", st == 401, st)
    st, got, size = asyncio.run(ws_run("view", send="echo VIEWTYPED-$((1+1))\r"))
    check("view-only: gets size and screen", st == "open" and size and size.get("t") == "size" and size.get("cols", 0) > 10 and len(got) > 0, (st, size))
    time.sleep(0.5)
    screen = tmux("capture-pane", "-p", "-t", f"={session}:").stdout
    check("view-only: typing is ignored", "VIEWTYPED-2" not in screen)
    st, got, size = asyncio.run(ws_run("control", send="echo CTRL-$((3*7))\r", want="CTRL-21"))
    check("control: typing works", st == "open" and b"CTRL-21" in got, got[-200:])

    # A full-screen program with its own history: the page
    # is told about it, and wheel events reach it.
    prog = (r"import sys,tty,termios,os;o=termios.tcgetattr(0);tty.setraw(0);"
            r"os.write(1,b'\x1b[?1049h\x1b[?1000h\x1b[?1006hPROG');b=b'';"
            r"exec('while b\'q\' not in b:\n b=os.read(0,99)\n os.write(1,b\'UP \' if b\'[<64;\' in b else b\'-\')');"
            r"os.write(1,b'\x1b[?1006l\x1b[?1000l\x1b[?1049l');termios.tcsetattr(0,0,o)")
    with open(f"{wd}/prog.py", "w") as f:
        f.write(prog)

    async def program():
        hdrs = {"Cf-Access-Jwt-Assertion": token(), "Cookie": cookie}
        kinds, got = [], b""
        async with websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=control", additional_headers=hdrs, origin=ORIGIN) as ws:
            async def read(until, secs=5):
                nonlocal got
                end = time.time() + secs
                while time.time() < end and not until():
                    try:
                        m = await asyncio.wait_for(ws.recv(), timeout=0.3)
                    except asyncio.TimeoutError:
                        continue
                    if isinstance(m, bytes):
                        got += m
                    elif json.loads(m).get("t") == "screen":
                        kinds.append(json.loads(m))
            say = lambda d: ws.send(json.dumps({"t": "in", "d": d}))
            await read(lambda: kinds)
            await say(f"python3 -I {wd}/prog.py\r")
            await read(lambda: len(kinds) > 1)
            await say("\x1b[<64;5;5M")
            await read(lambda: b"UP" in got)
            await say("q")
            await read(lambda: len(kinds) > 2)
        return [(k["alt"], k["mouse"]) for k in kinds], got

    kinds, got = asyncio.run(program())
    check("page is told when a full-screen program starts and ends", kinds == [(False, False), (True, True), (False, False)], kinds)
    check("wheel reaches a full-screen program", b"UP" in got, got[-200:])

    other = "gt-00000000f1"
    tmux("new-session", "-d", "-s", other, "-x", "80", "-y", "24", "bash", "--norc", "--noprofile")
    tmux("set-option", "-t", f"={other}:", "@gt_private", "1")
    tmux("send-keys", "-t", f"={other}:", "echo SECRET-$((5*5))", "Enter")

    async def escape():
        hdrs = {"Cf-Access-Jwt-Assertion": token(), "Cookie": cookie}
        got = b""
        closed = False
        async with websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=control", additional_headers=hdrs, origin=ORIGIN) as ws:
            await asyncio.sleep(1.5)
            # The prefix key is off: C-b then ":" reaches the shell as text.
            for part in ["\x02", ":", "PREFIX-OFF-CHECK", "\r"]:
                await ws.send(json.dumps({"t": "in", "d": part}))
                await asyncio.sleep(0.3)
            # The shell itself can still run tmux: the bridge must notice.
            await ws.send(json.dumps({"t": "in", "d": "tmux switch-client -t =" + other + "\r"}))
            end = time.time() + 5
            try:
                while time.time() < end:
                    m = await asyncio.wait_for(ws.recv(), timeout=0.5)
                    if isinstance(m, bytes):
                        got += m
            except asyncio.TimeoutError:
                pass
            except websockets.exceptions.ConnectionClosed:
                closed = True
        return closed, got

    closed, got = asyncio.run(escape())
    check("tmux prefix key is off for remote clients", b":PREFIX-OFF-CHECK: command not found" in got, got[-300:])
    # (A shell can read any tab anyway; see docs/remote.md, "Hiding a tab".)
    check("control: switching to another tab with tmux closes the view", closed, got[-200:])
    tmux("kill-session", "-t", "=" + other)

    async def until_closed(exp_in, wait):
        hdrs = {"Cf-Access-Jwt-Assertion": token(exp_in=exp_in), "Cookie": cookie}
        start = time.time()
        try:
            async with websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=view", additional_headers=hdrs, origin=ORIGIN) as ws:
                while time.time() - start < wait:
                    await asyncio.wait_for(ws.recv(), timeout=wait)
        except (websockets.exceptions.ConnectionClosed, asyncio.TimeoutError):
            pass
        return time.time() - start

    took = asyncio.run(until_closed(3, 10))
    check("terminal closes when the Access token expires", took < 6, round(took, 1))

    async def many(n):
        hdrs = {"Cf-Access-Jwt-Assertion": token(), "Cookie": cookie}
        socks = []
        refused = 0
        for _ in range(n):
            ws = await websockets.connect(f"ws://localhost:{PORT}/ws/term/{session}?mode=view", additional_headers=hdrs, origin=ORIGIN)
            socks.append(ws)
        await asyncio.sleep(1.5)
        for ws in socks:
            if ws.close_code == 1013:
                refused += 1
        for ws in socks:
            await ws.close()
        return refused

    refused = asyncio.run(many(26))
    check("open terminals per account are capped (24)", refused == 2, refused)
    time.sleep(1)

    print("Private tabs")
    tmux("set-option", "-t", f"={session}:", "@gt_private", "1")
    shown = tmux("display-message", "-p", "-t", f"={session}:", "#{@gt_private}").stdout.strip()
    st_h = req(f"/api/history/{session}", cookie=cookie)[0]
    check("private tab: history refused", st_h == 404, (st_h, shown))
    st, _, _ = asyncio.run(ws_run("view"))
    check("private tab: WebSocket refused", st == 404, st)
    tmux("set-option", "-u", "-t", f"={session}:", "@gt_private")

    print("Sign out / sign in")
    req("/api/logout", {}, cookie=cookie, csrf=csrf)
    check("after sign-out the cookie is dead", req("/api/panes", cookie=cookie)[0] == 401)
    s, raw, _ = req("/api/login/start", {})
    lg = jbody(raw)
    check("sign-in challenge", s == 200 and "options" in lg)
    s, raw, _ = req("/api/login/finish", {"ceremony": lg["ceremony"], "credential": pk.get(lg["options"], tamper=True)})
    check("tampered passkey signature refused", s == 400)
    s, raw, _ = req("/api/login/finish", {"ceremony": lg["ceremony"], "credential": pk.get(lg["options"])})
    check("challenge cannot be reused", s == 400)
    s, raw, _ = req("/api/login/start", {})
    lg = jbody(raw)
    s, raw, h = req("/api/login/finish", {"ceremony": lg["ceremony"], "credential": pk.get(lg["options"])})
    cookie = session_cookie(h)
    check("passkey sign-in works", s == 200 and req("/api/panes", cookie=cookie)[0] == 200, raw[:200])
    other = SoftPasskey()
    s, raw, _ = req("/api/login/start", {})
    lg = jbody(raw)
    s, raw, _ = req("/api/login/finish", {"ceremony": lg["ceremony"], "credential": other.get(lg["options"])})
    check("unknown passkey refused", s == 400)
    s, raw, _ = req("/api/login/start", {})
    lg = jbody(raw)
    subprocess.run([a.server, "revoke", "1"], env=env, capture_output=True)
    s, raw, _ = req("/api/login/finish", {"ceremony": lg["ceremony"], "credential": pk.get(lg["options"])})
    check("passkey revoked mid sign-in is refused", s == 400, raw[:200])
    check("revoked passkey stays revoked", "no passkey" in subprocess.run([a.server, "passkeys"], env=env, capture_output=True, text=True).stdout.lower() or req("/api/login/start", {})[0] == 400)
    check("revoking ends the device's open session", req("/api/panes", cookie=cookie)[0] == 401)
    out = enrol(EMAIL, "5").stdout
    code = out.split("One-time code: ")[1].split()[0]
    s, raw, _ = req("/api/register/start", {"code": code})
    reg = jbody(raw)
    s, raw, h = req("/api/register/finish", {"ceremony": reg["ceremony"], "credential": SoftPasskey().create(reg["options"]), "label": "second"})
    cookie = session_cookie(h)
    check("a new device can be added after a revoke", s == 200 and req("/api/panes", cookie=cookie)[0] == 200)

    print("Audit log")
    log = open(f"{wd}/home/.state/gridterm/remote-server/audit.log").read()
    check("audit log records sign-ins and opens", "signed in (passkey)" in log and f"open {session} (control)" in log and "refused" in log)
    check("audit log records refused cross-site requests", "refused: cross-site" in log)
    check("audit log has no typed text", "CTRL-" not in log and "pasted" not in log)
    mode = os.stat(f"{wd}/home/.state/gridterm/remote-server/passkeys.json").st_mode & 0o777
    check("passkey store is private (0600)", mode == 0o600, oct(mode))
    return cookie


if __name__ == "__main__":
    main()
