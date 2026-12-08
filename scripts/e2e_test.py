#!/usr/bin/env python3
"""End-to-end test against the fake NVR (examples/fakenvr.rs). Standard library only.

    cargo build --release && cargo build --release --example fakenvr
    python3 scripts/e2e_test.py [--keep]

Needs ffmpeg to make the test clip. Uses ports 18554 (RTSP), 18081 (HTTP tunnel), 18080 (camrelay).
"""
import base64
import http.client
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.path.join(ROOT, "target/release/camrelay")
FAKE = os.path.join(ROOT, "target/release/examples/fakenvr")
PORT = 18080
failures = []


def check(cond, msg):
    print(("  ok   " if cond else "  FAIL ") + msg)
    if not cond:
        failures.append(msg)


class Client:
    def __init__(self, headers=None):
        self.cookie = None
        self.headers = headers or {}

    def req(self, method, path, body=None):
        c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=120)
        h = {"X-Requested-With": "camrelay", **self.headers}
        if self.cookie:
            h["Cookie"] = self.cookie
        data = None
        if body is not None:
            data = json.dumps(body)
            h["Content-Type"] = "application/json"
        c.request(method, path, data, h)
        r = c.getresponse()
        raw = r.read()
        sc = r.getheader("Set-Cookie")
        if sc:
            self.cookie = sc.split(";")[0]
        try:
            j = json.loads(raw)
        except ValueError:
            j = None
        return r.status, j

    def get(self, p):
        return self.req("GET", p)

    def post(self, p, b=None):
        return self.req("POST", p, b if b is not None else {})


class WS:
    """Minimal WebSocket client."""

    def __init__(self, path, cookie=None):
        self.s = socket.create_connection(("127.0.0.1", PORT), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        hdr = f"GET {path} HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
        if cookie:
            hdr += f"Cookie: {cookie}\r\n"
        self.s.sendall((hdr + "\r\n").encode())
        buf = b""
        while b"\r\n\r\n" not in buf:
            buf += self.s.recv(4096)
        head, self.buf = buf.split(b"\r\n\r\n", 1)
        self.status = int(head.split()[1])

    def _need(self, n):
        while len(self.buf) < n:
            d = self.s.recv(65536)
            if not d:
                raise EOFError
            self.buf += d

    def recv(self):
        self._need(2)
        op = self.buf[0] & 0x0F
        n = self.buf[1] & 0x7F
        off = 2
        if n == 126:
            self._need(4)
            n = struct.unpack(">H", self.buf[2:4])[0]
            off = 4
        elif n == 127:
            self._need(10)
            n = struct.unpack(">Q", self.buf[2:10])[0]
            off = 10
        self._need(off + n)
        payload = self.buf[off:off + n]
        self.buf = self.buf[off + n:]
        return op, payload

    def collect(self, seconds):
        texts, frames = [], []
        end = time.time() + seconds
        try:
            while time.time() < end:
                self.s.settimeout(max(0.1, end - time.time()))
                op, p = self.recv()
                if op == 1:
                    texts.append(json.loads(p))
                elif op == 2:
                    frames.append(p)
                elif op == 8:
                    break
        except (socket.timeout, EOFError, ConnectionResetError):
            pass
        return texts, frames

    def close(self):
        try:
            self.s.sendall(bytes([0x88, 0x80, 0, 0, 0, 0]))
            self.s.close()
        except OSError:
            pass


def statuses(texts):
    return [t["s"] for t in texts if t.get("t") == "status"]


def main():
    tmp = tempfile.mkdtemp(prefix="camrelay-e2e-")
    clip = os.path.join(tmp, "test.h264")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=15", "-t", "10",
                    "-pix_fmt", "yuv420p", "-c:v", "libx264", "-profile:v", "baseline", "-g", "30",
                    "-bsf:v", "h264_mp4toannexb", "-f", "h264", clip], check=True)
    clip265 = os.path.join(tmp, "test.h265")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=15", "-t", "10",
                    "-pix_fmt", "yuv420p", "-c:v", "libx265", "-x265-params", "keyint=30:bframes=0:log-level=error",
                    "-bsf:v", "hevc_mp4toannexb", "-f", "hevc", clip265], check=True)
    fake_log = open(os.path.join(tmp, "fake.log"), "w")
    srv_log = open(os.path.join(tmp, "server.log"), "w")
    fake = subprocess.Popen([FAKE, clip, "--rtsp", "18554", "--http", "18081", "--user", "viewer", "--pass", "secret1",
                             "--hevc", clip265],
                            stderr=fake_log)
    cfg = os.path.join(tmp, "config.json")
    srv = subprocess.Popen([BIN, "--listen", f"127.0.0.1:{PORT}", "--config", cfg, "--max-streams", "2"], stderr=srv_log)
    time.sleep(0.8)
    try:
        run(cfg, tmp)
    finally:
        srv.terminate()
        fake.terminate()
        srv.wait()
        fake.wait()
    print(f"\nlogs: {tmp}")
    if failures:
        print(f"{len(failures)} FAILED")
        sys.exit(1)
    print("ALL PASSED")


def run(cfg, tmp):
    anon = Client({"Accept-Language": "vi-VN,vi;q=0.9"})
    print("setup")
    st, me = anon.get("/api/me")
    check(st == 200 and me["setup"] and me["setup_allowed"] and me["lang"] == "vi", "first run asks for admin setup, lang vi")
    st, _ = Client({"Accept-Language": "fr-FR"}).get("/api/me")
    check(Client({"Accept-Language": "fr"}).get("/api/me")[1]["lang"] == "en", "French browser falls back to English")
    st, j = anon.req("POST", "/api/setup", {"username": "boss", "password": "adminpw1"})
    check(st == 200, "create first admin")
    check(oct(os.stat(cfg).st_mode & 0o777) == "0o600", "config file mode 600")
    admin = anon
    st, j = Client().post("/api/setup", {"username": "x", "password": "123456"})
    check(st == 409, "second setup refused")
    st, j = Client({"X-Requested-With": "nope"}).post("/api/login", {"username": "boss", "password": "adminpw1"})
    check(st == 403, "POST without CSRF header refused")

    print("NVRs")
    st, j = admin.post("/api/admin/nvrs", {"name": "Home", "host": "127.0.0.1", "port": 18081, "transport": "http",
                                            "username": "viewer", "password": "secret1", "channels": 4})
    check(st == 200, "add NVR 1 (RTSP over HTTP)")
    nvr1 = j["id"]
    t0 = time.time()
    st, j = admin.post("/api/admin/nvrs/test", {"id": nvr1, "host": "127.0.0.1", "port": 18081, "transport": "http",
                                                 "username": "viewer", "password": "", "channels": 4})
    chans = [c["channel"] for c in j.get("channels", [])]
    check(st == 200 and j["ok"] and chans == [1, 2, 3], f"test lists channels 1,2,3 ({chans}) in {time.time() - t0:.1f}s")
    sub = j["channels"][0]["sub"]
    check(sub == {"codec": "h264", "width": 320, "height": 240}, f"channel 1 is H.264 320x240 ({sub})")
    ch3 = j["channels"][2]["main"] if len(j["channels"]) > 2 else None
    check(ch3 == {"codec": "h265", "width": 640, "height": 360}, f"channel 3 is H.265 640x360 ({ch3})")
    st, j = admin.post("/api/admin/nvrs", {"name": "Ghost", "host": "127.0.0.1", "port": 18999, "transport": "rtsp",
                                            "username": "a", "password": "b", "channels": 2})
    nvr2 = j["id"]
    st, j = admin.post("/api/admin/nvrs/test", {"id": nvr2, "host": "127.0.0.1", "port": 18999, "transport": "rtsp",
                                                 "username": "a", "password": "", "channels": 2})
    check(j == {"ok": False, "error": "unreachable"}, "unreachable NVR reported")
    st, j = admin.post("/api/admin/nvrs", {"name": "Wrong pw", "host": "127.0.0.1", "port": 18554, "transport": "rtsp",
                                            "username": "viewer", "password": "bad", "channels": 2})
    nvr3 = j["id"]
    fails_before = open(os.path.join(tmp, "fake.log")).read().count("FAILED LOGIN")
    st, j = admin.post("/api/admin/nvrs/test", {"id": nvr3, "host": "127.0.0.1", "port": 18554, "transport": "rtsp",
                                                 "username": "viewer", "password": "", "channels": 2})
    time.sleep(0.2)
    fails = open(os.path.join(tmp, "fake.log")).read().count("FAILED LOGIN") - fails_before
    check(j.get("error") == "auth" and fails == 1, f"wrong NVR password: reported, tried exactly once ({fails})")

    cams = []
    for nv, ch, name in [(nvr1, 1, "Gate"), (nvr1, 2, "Yard"), (nvr2, 1, "Ghost cam"), (nvr3, 1, "Locked cam"),
                         (nvr1, 3, "HEVC cam")]:
        st, j = admin.post("/api/admin/cameras", {"nvr_id": nv, "channel": ch, "subtype": 1, "name": name})
        cams.append(j["id"])
    gate, yard, ghost, locked, hevc = cams

    print("users and permissions")
    st, j = admin.post("/api/admin/users", {"username": "mom", "role": "viewer", "password": "viewpw1", "grant_nvrs": [nvr1]})
    check(st == 200, "create viewer with NVR 1 grant")
    mom_id = j["id"]
    mom = Client()
    st, _ = mom.get("/api/cameras")
    check(st == 401, "camera list needs login (401)")
    ws = WS(f"/ws/cam/{gate}")
    texts, _ = ws.collect(1)
    check(statuses(texts) == ["unauthorized"], "stream without login refused")
    st, j = mom.post("/api/login", {"username": "mom", "password": "viewpw1"})
    check(st == 200, "viewer login")
    st, j = mom.get("/api/cameras")
    names = [c["name"] for g in j["groups"] for c in g["cameras"]]
    check(names == ["Gate", "Yard", "HEVC cam"], f"viewer sees only NVR 1 cameras ({names})")
    st, _ = mom.get("/api/admin/state")
    check(st == 403, "viewer cannot open admin (403)")
    ws = WS(f"/ws/cam/{ghost}", mom.cookie)
    texts, _ = ws.collect(1)
    check(statuses(texts) == ["forbidden"], "viewer opening other NVR camera refused")

    print("streaming")
    viewers = [WS(f"/ws/cam/{gate}", mom.cookie) for _ in range(3)]
    results = []
    for v in viewers:
        texts, frames = v.collect(3)
        results.append((texts, frames))
    texts, frames = results[0]
    codec = [t["codec"] for t in texts if t.get("t") == "codec"]
    check(codec == ["avc1.42c00c"], f"codec message {codec}")
    check(len(frames) > 20 and frames[0][4:8] == b"ftyp", f"init segment then {len(frames) - 1} fragments")
    check(frames[1][4:8] == b"moof" if len(frames) > 1 else False, "fragments are moof+mdat")
    # Write what a browser would get and verify with ffprobe
    mp4 = os.path.join(tmp, "ws.mp4")
    with open(mp4, "wb") as f:
        for fr in frames:
            f.write(fr)
    pr = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-show_entries", "stream=codec_name,width,height,nb_read_frames",
                         "-of", "json", mp4], capture_output=True, text=True)
    info = json.loads(pr.stdout)["streams"][0] if pr.returncode == 0 else {}
    check(info.get("codec_name") == "h264" and info.get("width") == 320, f"ffprobe on WebSocket output: {info}")
    st, j = admin.get("/api/admin/state")
    s = [x for x in j["status"]["streams"] if x["cam_id"] == gate]
    check(len(s) == 1 and s[0]["viewers"] == 3 and s[0]["status"] == "live", f"one NVR stream shared by 3 viewers ({s})")

    print("independence and busy limit")
    w_ghost = WS(f"/ws/cam/{ghost}", admin.cookie)
    texts, _ = w_ghost.collect(2.5)
    check("retrying" in statuses(texts), f"unreachable NVR camera retries ({statuses(texts)})")
    texts, frames = viewers[0].collect(2)
    check(len(frames) >= 25, f"NVR 1 keeps streaming while NVR 2 is down ({len(frames)} frames in 2 s)")
    w_busy = WS(f"/ws/cam/{yard}", admin.cookie)
    texts, _ = w_busy.collect(1)
    check(statuses(texts) == ["busy"], f"third camera over limit 2 says busy ({statuses(texts)})")
    texts, frames = viewers[1].collect(1)
    check(len(frames) >= 10, "existing streams unaffected by busy refusal")
    w_ghost.close()

    print("wrong NVR password in streaming path")
    st, j = admin.post("/api/admin/settings", {"max_streams": None})
    # nvr3 was marked auth-failed by the test: no connection attempt at all
    fails_before = open(os.path.join(tmp, "fake.log")).read().count("FAILED LOGIN")
    w = WS(f"/ws/cam/{locked}", admin.cookie)
    texts, _ = w.collect(1.5)
    fails = open(os.path.join(tmp, "fake.log")).read().count("FAILED LOGIN") - fails_before
    check(statuses(texts) == ["auth"] and fails == 0, f"NVR with known-bad password is not retried ({statuses(texts)}, {fails} attempts)")

    print("kick on delete")
    st, _ = admin.post(f"/api/admin/users/{mom_id}/delete")
    texts, _ = viewers[2].collect(1)
    check("kicked" in statuses(texts), f"deleted user's stream is closed ({statuses(texts)[-2:]})")
    st, _ = mom.get("/api/cameras")
    check(st == 401, "deleted user's session is gone")
    for v in viewers:
        v.close()

    print("login lockout")
    st, j = admin.post("/api/admin/users", {"username": "kid", "role": "viewer", "password": "kidpw12", "grant_cams": [yard]})
    kid = Client()
    for i in range(5):
        st, _ = kid.post("/api/login", {"username": "kid", "password": "nope"})
    st, j = kid.post("/api/login", {"username": "kid", "password": "kidpw12"})
    check(st == 429 and j["error"] == "locked", "6th attempt locked even with the right password")
    st, j = admin.get("/api/admin/state")
    check(j["log"][0]["result"] == "locked", "login log records the lockout")

    print("idle disconnect (waits ~35 s)")
    time.sleep(35)
    st, j = admin.get("/api/admin/state")
    check(j["status"]["active"] == 0, f"streams stop 30 s after the last viewer leaves (active={j['status']['active']})")

    print("H.265 passthrough")
    w = WS(f"/ws/cam/{hevc}", admin.cookie)
    texts, frames = w.collect(3)
    w.close()
    codec = [t["codec"] for t in texts if t.get("t") == "codec"]
    check(codec == ["hvc1.1.6.L63.90"], f"H.265 codec string {codec}")
    mp4 = os.path.join(tmp, "ws265.mp4")
    with open(mp4, "wb") as f:
        for fr in frames:
            f.write(fr)
    pr = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-show_entries",
                         "stream=codec_name,codec_tag_string,width,height,nb_read_frames", "-of", "json", mp4],
                        capture_output=True, text=True)
    info = json.loads(pr.stdout)["streams"][0] if pr.returncode == 0 else {}
    check(info.get("codec_name") == "hevc" and info.get("codec_tag_string") == "hvc1" and info.get("width") == 640
          and int(info.get("nb_read_frames", 0)) > 20, f"WebSocket H.265 output decodes: {info}")

    print("delete NVR cascades")
    st, _ = admin.post(f"/api/admin/nvrs/{nvr1}/delete")
    st, j = admin.get("/api/admin/state")
    kid_user = [u for u in j["users"] if u["username"] == "kid"][0]
    check(kid_user["grant_cams"] == [] and all(c["nvr_id"] != nvr1 for c in j["cameras"]), "cameras and grants removed with NVR")
    saved = json.load(open(cfg))
    check(all(n["id"] != nvr1 for n in saved["nvrs"]) and "secret1" not in json.dumps(j), "saved to disk; NVR password never sent to browser")


if __name__ == "__main__":
    main()
