#!/usr/bin/env python3
"""Fake Google Cast receiver for testing TV Cast without a Chromecast.

Speaks Cast V2 (TLS, length-prefixed protobuf CastMessage, JSON payloads) like a real device:
platform receiver (GET_STATUS / LAUNCH / STOP / SET_VOLUME), heartbeat, and a fake Default
Media Receiver (LOAD / PLAY / PAUSE / SEEK / STOP / GET_STATUS). On LOAD it really fetches the
media from TV Cast with an Origin header, like the Chromecast's browser engine: files with a
Range request, HLS by polling the playlist and downloading every new segment (saved to
--save-dir), and checks the CORS header. It also advertises itself over Bonjour (dns-sd -R).

  python3 packaging/fake_cast_receiver.py [--port 8009] [--name "Fake Cast"] [--save-dir DIR]

"""
import argparse, json, os, socket, ssl, struct, subprocess, sys, tempfile, threading, time, urllib.request

NS_CONN = "urn:x-cast:com.google.cast.tp.connection"
NS_HB = "urn:x-cast:com.google.cast.tp.heartbeat"
NS_RECV = "urn:x-cast:com.google.cast.receiver"
NS_MEDIA = "urn:x-cast:com.google.cast.media"
APP = "CC1AD845"


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def varint(v):
    out = b""
    while v >= 0x80:
        out += bytes([(v & 0x7F) | 0x80])
        v >>= 7
    return out + bytes([v])


def encode(src, dst, ns, payload):
    def s(field, val):
        b = val.encode()
        return varint(field << 3 | 2) + varint(len(b)) + b
    m = varint(1 << 3) + varint(0) + s(2, src) + s(3, dst) + s(4, ns) + varint(5 << 3) + varint(0) + s(6, json.dumps(payload))
    return struct.pack(">I", len(m)) + m


def decode(b):
    i, out = 0, {}
    def rv():
        nonlocal i
        v, shift = 0, 0
        while True:
            x = b[i]; i += 1
            v |= (x & 0x7F) << shift
            if not x & 0x80:
                return v
            shift += 7
    while i < len(b):
        key = rv()
        if key & 7 == 0:
            out[key >> 3] = rv()
        elif key & 7 == 2:
            n = rv(); out[key >> 3] = b[i:i + n]; i += n
        else:
            raise ValueError("wire type %d" % (key & 7))
    return out[2].decode(), out[3].decode(), out[4].decode(), json.loads(out.get(6, b"null") or b"null")


class Receiver:
    def __init__(self, a):
        self.a = a
        self.lock = threading.Lock()
        self.app = None  # (transport, session)
        self.volume = 0.5
        self.media = None  # dict
        self.msid = 0
        self.fetcher_stop = threading.Event()

    # ------------------------------------------------------------ status payloads
    def recv_status(self):
        apps = []
        if self.app:
            apps.append({"appId": APP, "displayName": "Default Media Receiver", "transportId": self.app[0], "sessionId": self.app[1],
                         "namespaces": [{"name": NS_MEDIA}], "statusText": "Fake"})
        return {"applications": apps, "volume": {"level": self.volume, "muted": False}}

    def media_status(self):
        m = self.media
        if not m:
            return []
        t = m["pos"]
        if m["state"] == "PLAYING":
            t += time.time() - m["since"]
        st = {"mediaSessionId": m["id"], "playerState": m["state"], "currentTime": t, "supportedMediaCommands": 15,
              "volume": {"level": self.volume, "muted": False}, "media": {"contentId": m["url"], "streamType": m["stream"],
              "contentType": m["mime"], "duration": m.get("duration")}}
        if m["state"] == "IDLE":
            st["idleReason"] = m.get("idle", "FINISHED")
        return [st]

    # ------------------------------------------------------------ media fetching (what a real player does)
    def fetch(self, url, rng=None):
        req = urllib.request.Request(url, headers={"Origin": "https://www.gstatic.com", "User-Agent": "FakeCast/1.0 CrKey/1.56"})
        if rng:
            req.add_header("Range", rng)
        with urllib.request.urlopen(req, timeout=10) as r:
            return r.status, dict(r.headers), r.read()

    def play_media(self, url, mime, live):
        """Returns (ok, error). For HLS it keeps a thread polling the playlist."""
        try:
            if mime.endswith("mpegurl") or url.endswith(".m3u8"):
                st, h, body = self.fetch(url)
                if h.get("Access-Control-Allow-Origin") != "*":
                    return False, "missing CORS header on playlist"
                text = body.decode()
                if "#EXTM3U" not in text:
                    return False, "not a playlist"
                log("[hls] playlist OK (%d segments, CORS ok)" % text.count("#EXTINF"))
                self.fetcher_stop.clear()
                threading.Thread(target=self.hls_loop, args=(url, live), daemon=True).start()
                return True, None
            st, h, body = self.fetch(url, "bytes=0-65535")
            log("[file] %s %d, %s, %s, %d bytes, CORS=%s" % (url, st, h.get("Content-Type"), h.get("Content-Range"), len(body), h.get("Access-Control-Allow-Origin")))
            return st in (200, 206), None
        except Exception as e:
            return False, str(e)

    def hls_loop(self, url, live):
        base = url.rsplit("/", 1)[0]
        seen, t0, total = set(), time.time(), 0
        os.makedirs(self.a.save_dir, exist_ok=True)
        while not self.fetcher_stop.is_set():
            try:
                _, _, body = self.fetch(url)
                lines = body.decode().splitlines()
                segs = [l for l in lines if l and not l.startswith("#")]
                for s in segs:
                    if s in seen:
                        continue
                    seen.add(s)
                    st, h, data = self.fetch(base + "/" + s)
                    total += len(data)
                    ok = data[:1] == b"\x47"
                    open(os.path.join(self.a.save_dir, s), "wb").write(data)
                    log("[hls] seg %s %d KB ts=%s (%d listed)" % (s, len(data) // 1024, ok, len(segs)))
                if "#EXT-X-ENDLIST" in lines:
                    log("[hls] ENDLIST after %.1f s, %d KB" % (time.time() - t0, total // 1024))
                    if not live:
                        break
            except Exception as e:
                log("[hls] fetch error:", e)
            time.sleep(0.5)

    # ------------------------------------------------------------ protocol
    def handle(self, conn):
        buf = b""
        conn.settimeout(1.0)
        last_ping = time.time()

        def send(src, dst, ns, p):
            conn.sendall(encode(src, dst, ns, p))

        while True:
            try:
                chunk = conn.recv(65536)
                if not chunk:
                    log("sender closed")
                    return
                buf += chunk
            except socket.timeout:
                pass
            if time.time() - last_ping > 5:
                send("receiver-0", "sender-0", NS_HB, {"type": "PING"})
                last_ping = time.time()
            while len(buf) >= 4:
                n = struct.unpack(">I", buf[:4])[0]
                if len(buf) < 4 + n:
                    break
                src, dst, ns, p = decode(buf[4:4 + n])
                buf = buf[4 + n:]
                if ns != NS_HB:
                    log("←", dst, ns.rsplit(".", 1)[-1], json.dumps(p))
                self.dispatch(src, dst, ns, p or {}, send)

    def dispatch(self, src, dst, ns, p, send):
        t = p.get("type")
        rid = p.get("requestId", 0)
        with self.lock:
            if ns == NS_HB:
                if t == "PING":
                    send(dst, src, NS_HB, {"type": "PONG"})
                return
            if ns == NS_CONN:
                return
            if ns == NS_RECV:
                if t == "LAUNCH":
                    time.sleep(0.3)
                    self.app = ("web-%d" % int(time.time()), "sess-%d" % int(time.time()))
                elif t == "STOP":
                    self.app, self.media = None, None
                    self.fetcher_stop.set()
                elif t == "SET_VOLUME":
                    self.volume = p.get("volume", {}).get("level", self.volume)
                send("receiver-0", src, NS_RECV, {"type": "RECEIVER_STATUS", "requestId": rid, "status": self.recv_status()})
                return
            if ns == NS_MEDIA:
                if not self.app or dst != self.app[0]:
                    send(dst, src, NS_MEDIA, {"type": "INVALID_REQUEST", "requestId": rid, "reason": "INVALID_COMMAND"})
                    return
                m = self.media
                now = time.time()
                if t == "LOAD":
                    md = p.get("media", {})
                    self.fetcher_stop.set()
                    ok, err = self.play_media(md.get("contentId"), md.get("contentType", ""), md.get("streamType") == "LIVE")
                    if not ok:
                        log("LOAD_FAILED:", err)
                        send(dst, src, NS_MEDIA, {"type": "LOAD_FAILED", "requestId": rid, "detailedErrorCode": 104, "reason": err})
                        return
                    self.msid += 1
                    self.media = {"id": self.msid, "url": md.get("contentId"), "mime": md.get("contentType"), "stream": md.get("streamType"),
                                  "state": "PLAYING" if p.get("autoplay", True) else "PAUSED", "pos": p.get("currentTime", 0) or 0, "since": now,
                                  "duration": md.get("duration")}
                elif m and t in ("PLAY", "PAUSE", "SEEK", "STOP"):
                    cur = m["pos"] + (now - m["since"] if m["state"] == "PLAYING" else 0)
                    if t == "PLAY":
                        m.update(state="PLAYING", pos=cur, since=now)
                    elif t == "PAUSE":
                        m.update(state="PAUSED", pos=cur, since=now)
                    elif t == "SEEK":
                        m.update(pos=p.get("currentTime", cur), since=now)
                    else:
                        m.update(state="IDLE", idle="CANCELLED", pos=cur, since=now)
                        self.fetcher_stop.set()
                elif t in ("PLAY", "PAUSE", "SEEK", "STOP"):
                    send(dst, src, NS_MEDIA, {"type": "INVALID_REQUEST", "requestId": rid, "reason": "INVALID_MEDIA_SESSION_ID"})
                    return
                send(dst, src, NS_MEDIA, {"type": "MEDIA_STATUS", "requestId": rid, "status": self.media_status()})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8009)
    ap.add_argument("--name", default="Fake Cast")
    ap.add_argument("--save-dir", default=os.path.join(tempfile.gettempdir(), "fake-cast-segments"))
    ap.add_argument("--no-bonjour", action="store_true")
    a = ap.parse_args()
    d = tempfile.mkdtemp(prefix="fakecast-")
    key, crt = os.path.join(d, "k.pem"), os.path.join(d, "c.pem")
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", crt, "-days", "2", "-subj", "/CN=fakecast"],
                   check=True, capture_output=True)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(crt, key)
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("0.0.0.0", a.port))
    srv.listen(4)
    bonjour = None
    if not a.no_bonjour:
        bonjour = subprocess.Popen(["dns-sd", "-R", a.name, "_googlecast._tcp", "local", str(a.port), "id=fakecast0001", "md=Fake Chromecast",
                                    "fn=" + a.name, "ve=05", "ca=4101", "st=0"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    log("fake Cast receiver on port %d (segments → %s)" % (a.port, a.save_dir))
    r = Receiver(a)
    try:
        while True:
            c, addr = srv.accept()
            try:
                tc = ctx.wrap_socket(c, server_side=True)
            except Exception as e:
                log("TLS failed:", e)
                continue
            log("sender connected from", addr[0])
            threading.Thread(target=r.handle, args=(tc,), daemon=True).start()
    except KeyboardInterrupt:
        pass
    finally:
        if bonjour:
            bonjour.terminate()


if __name__ == "__main__":
    main()
