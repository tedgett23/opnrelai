#!/usr/bin/env python3
"""Runs three gateway nodes against a throwaway Postgres container and breaks things under load.

Usage: scripts/ha-test.py path/to/opnrelai     (needs podman and free ports 5499, 18080-18083)

Checks that killing a node only affects requests on that node, that traffic continues while
Postgres is down, that nodes pick up changes again once it returns, and that no request log
or count towards a limit is lost on the nodes that stayed up.
"""
import http.client, http.server, json, os, signal, socketserver, subprocess, sys, tempfile, threading, time

BINARY = os.path.abspath(sys.argv[1])
PG, PG_PORT, MOCK_PORT, PORTS = "opnrelai-ha-test-pg", 5499, 18080, [18081, 18082, 18083]


class Mock(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def reply(self, body):
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply(b'{"data":[{"id":"tiny"}]}')

    def do_POST(self):
        self.rfile.read(int(self.headers["content-length"]))
        time.sleep(0.02)
        self.reply(b'{"choices":[]}')

    def log_message(self, *_):
        pass


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = daemon_threads = True
    request_queue_size = 128

    def handle_error(self, *_):
        pass  # killed nodes drop their connections


def call(port, method, path, body=None, **headers):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        c.request(method, path, json.dumps(body) if body is not None else None, {"content-type": "application/json", **headers})
        r = c.getresponse()
        data = r.read()
        return r.status, r.headers, json.loads(data) if data and "json" in r.headers.get("content-type", "") else None
    finally:
        c.close()


def wait(what, check, seconds=40):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if check():
                return
        except OSError:
            pass
        time.sleep(0.1)
    raise SystemExit(f"FAILED: timed out waiting for {what}")


def podman(*args, check=True):
    subprocess.run(["podman", *args], check=check, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE if check else subprocess.DEVNULL)


results, lock, running = [], threading.Lock(), True


def load(port, key):
    while running:
        try:
            status = call(port, "POST", "/v1/chat/completions", {"model": "mock/tiny"}, authorization=f"Bearer {key}")[0]
        except (OSError, http.client.HTTPException):
            status = 0
            time.sleep(0.05)
        with lock:
            results.append((time.time(), port, status))


def expect_ok(phase, since, ports):
    with lock:
        seen = [(p, s) for t, p, s in results if t >= since and p in ports]
    bad = [x for x in seen if x[1] != 200]
    print(f"{phase}: {len(seen)} requests on {len(ports)} nodes, {len(bad)} failed")
    if bad or {p for p, _ in seen} != set(ports):
        raise SystemExit(f"FAILED: {phase}: {bad[:5]}")


def main():
    global running
    nodes = {}
    tmp = tempfile.TemporaryDirectory()
    logs = open(os.path.join(tmp.name, "nodes.log"), "w+")
    podman("run", "-d", "--name", PG, "--network=host", "-e", "POSTGRES_PASSWORD=t", "docker.io/library/postgres:19-alpine",
           "-c", f"port={PG_PORT}", "-c", "listen_addresses=127.0.0.1")
    try:
        threading.Thread(target=Server(("127.0.0.1", MOCK_PORT), Mock).serve_forever, daemon=True).start()

        def start(port):
            env = {**os.environ, "OPNRELAI_LISTEN": f"127.0.0.1:{port}", "OPNRELAI_MASTER_KEY": "A" * 43 + "=", "OPNRELAI_PRICE_LIST_URL": "off",
                   "DATABASE_URL": f"postgres://postgres:t@127.0.0.1:{PG_PORT}/postgres"}
            nodes[port] = subprocess.Popen([BINARY], env=env, stdout=logs, stderr=logs)

        for p in PORTS:
            start(p)
        for p in PORTS:
            wait(f"node {p}", lambda: call(p, "GET", "/healthz")[0] == 200)
        a, b, c = PORTS
        _, h, _ = call(a, "POST", "/api/setup", {"email": "a@example.com", "password": "long enough"})
        cookie = h["set-cookie"].split(";")[0]
        status, _, body = call(a, "POST", "/api/providers", {"name": "mock", "kind": "custom", "base_url": f"http://127.0.0.1:{MOCK_PORT}/v1"}, cookie=cookie)
        assert status == 201, body
        new_key = lambda name: call(a, "POST", "/api/keys", {"name": name, "limits": [{"metric": "requests", "period": "month", "amount": 10**9}]}, cookie=cookie)[2]["secret"]
        works = lambda port, key: call(port, "POST", "/v1/chat/completions", {"model": "tiny"}, authorization=f"Bearer {key}")[0] == 200
        # One key per node, so the logs show which node wrote them.
        keys = {p: new_key(f"node-{p}") for p in PORTS}
        for p in PORTS:
            wait(f"the key to reach {p}", lambda: works(p, keys[p]), 5)

        for p in PORTS:
            for _ in range(4):
                threading.Thread(target=load, args=(p, keys[p]), daemon=True).start()
        t = time.time(); time.sleep(2)
        expect_ok("all healthy", t, PORTS)

        t = time.time()
        nodes[c].kill(); nodes[c].wait(); time.sleep(2)
        expect_ok("one node killed", t, [a, b])

        t = time.time()
        podman("kill", PG); time.sleep(10)
        expect_ok("Postgres killed", t, [a, b])

        t = time.time()
        podman("start", PG)
        start(c)
        wait("the killed node to return", lambda: works(c, keys[c]))
        # Written on one node after the outage, so this proves the others reconnected.
        box = {}
        def try_create():
            status, _, body = call(a, "POST", "/api/keys", {"name": "after"}, cookie=cookie)
            if status == 201:
                box["key"] = body["secret"]
            return status == 201
        wait("writes to recover", try_create)
        made = time.time()
        for p in PORTS:
            wait(f"the new key to reach {p}", lambda: works(p, box["key"]), 20)
        print(f"after recovery, a new key reached every node in {time.time() - made:.2f}s")
        expect_ok("Postgres recovery", t, [a, b])

        t = time.time()
        nodes[b].send_signal(signal.SIGTERM)
        code = nodes[b].wait(timeout=35)
        print(f"graceful stop: exit code {code} in {time.time() - t:.2f}s")
        assert code == 0

        running = False
        time.sleep(1)
        with lock:
            sent = {p: sum(1 for _, port, s in results if port == p and s == 200) for p in (a, b)}
        def logged(p):
            sql = f"select count(*) from request_logs where key_name = 'node-{p}'"
            return int(subprocess.run(["podman", "exec", PG, "psql", "-U", "postgres", "-p", str(PG_PORT), "-h", "127.0.0.1", "-Atc", sql],
                                      check=True, capture_output=True, text=True).stdout)
        # Node b has already exited, so its logs must be there now.
        n = logged(b)
        assert n >= sent[b], f"the stopped node logged {n} of {sent[b]} requests"
        wait("the logs of the running node", lambda: logged(a) >= sent[a], 10)
        def counted(p):
            keys = call(a, "GET", "/api/keys", cookie=cookie)[2]
            return next(k for k in keys if k["name"] == f"node-{p}")["limits"][0]["used"]
        wait("usage to be counted", lambda: all(counted(p) >= sent[p] for p in (a, b)), 10)
        print(f"limits: counted {counted(a) + counted(b)} requests")
        print(f"logs: all {sent[a] + sent[b]} successful requests on the surviving nodes are in the database")
        print("PASSED")
    except BaseException:
        logs.seek(0)
        print("".join(logs.readlines()[-20:]), file=sys.stderr)
        raise
    finally:
        running = False
        for n in nodes.values():
            n.kill()
        podman("rm", "-f", "-v", PG, check=False)


main()
