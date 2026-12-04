# -*- coding: utf-8 -*-
# 通过 GitHub Git Data API 创建完整提交并建立 main 分支引用。
# 为什么不用 git push：github.com 直连被间歇重置，而 api.github.com
# 可以通过 --resolve 指向可用前端 IP 稳定访问。凭据只在本进程内读取。
import base64
import json
import os
import socket
import ssl
import sys
import time

API_IP = "140.82.112.6"          # api.github.com 可用前端（hosts 里的 20.27.177.113 已过期）
HOST = "api.github.com"
REPO = "Xmboor/legado-rs"
ROOT = os.path.dirname(os.path.abspath(__file__))

def load_token():
    # 凭据从 stdin 传入（bash 管道接 git-credential-manager），不落盘
    import sys
    for line in sys.stdin.read().splitlines():
        if line.startswith("password="):
            return line.strip().split("=", 1)[1]
    raise SystemExit("stdin 里没有 password=")

TOKEN = load_token()

def request(method, path, payload=None, binary=False, retries=4):
    """连固定 IP、SNI 用真实域名，绕过 hosts 里的过期映射"""
    body = None if payload is None else json.dumps(payload).encode("utf-8")
    headers = {
        "Authorization": "token " + TOKEN,
        "Accept": "application/vnd.github+json",
        "Content-Type": "application/json",
        "User-Agent": "legado-rs-push/1.0",
        "Connection": "close",
    }
    last_err = None
    for attempt in range(retries):
        try:
            ctx = ssl.create_default_context()
            raw = socket.create_connection((API_IP, 443), timeout=30)
            sock = ctx.wrap_socket(raw, server_hostname=HOST)
            req = (
                f"{method} /repos/{REPO}/{path} HTTP/1.1\r\n"
                f"Host: {HOST}\r\n"
                + "".join(f"{k}: {v}\r\n" for k, v in headers.items())
                + (f"Content-Length: {len(body)}\r\n" if body is not None else "")
                + "Connection: close\r\n\r\n"
            ).encode("utf-8")
            if body is not None:
                req += body
            sock.sendall(req)
            chunks = []
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
            sock.close()
            data = b"".join(chunks)
            head, _, rest = data.partition(b"\r\n\r\n")
            # 处理分块响应
            status = int(head.split(b" ")[1])
            body_out = rest
            if b"transfer-encoding: chunked" in head.lower():
                out = b""
                while body_out:
                    line_end = body_out.find(b"\r\n")
                    size = int(body_out[:line_end], 16)
                    if size == 0:
                        break
                    out += body_out[line_end + 2 : line_end + 2 + size]
                    body_out = body_out[line_end + 2 + size + 2 :]
                body_out = out
            return status, json.loads(body_out.decode("utf-8", "replace") or "{}")
        except Exception as e:  # noqa: BLE001
            last_err = e
            time.sleep(1.5 * (attempt + 1))
    raise SystemExit(f"API 请求失败 {method} {path}: {last_err}")

def collect_files():
    out = []
    for dirpath, dirnames, filenames in os.walk(ROOT):
        dirnames[:] = [d for d in dirnames if d not in (".git", "target", "legado-rs-data", "fixtures_html")]
        for name in filenames:
            if name in ("check.txt", "t.txt", "f.txt") or name.startswith("patch_"):
                continue
            full = os.path.join(dirpath, name)
            rel = os.path.relpath(full, ROOT).replace("\\", "/")
            out.append((rel, full))
    out.sort()
    return out

files = collect_files()
print(f"共 {len(files)} 个文件", flush=True)

# 空仓库上 git/blobs 会 409，先用 Contents API 落一个 README 初始化分支
init_sha = None
status, probe = request("GET", "branches/main", None)
if status == 200:
    init_sha = probe["commit"]["sha"]
else:
    readme = base64.b64encode(
        "# legado-rs\n\n阅读(legado) 书源引擎与桌面阅读器的 Rust 实现。详见提交说明。\n".encode("utf-8")
    ).decode("ascii")
    status, created = request(
        "PUT",
        "contents/README.md",
        {
            "message": "init: README",
            "content": readme,
        },
    )
    if status not in (200, 201):
        raise SystemExit(f"初始化 README 失败: HTTP {status} {created}")
    init_sha = created["commit"]["sha"]
    print("仓库已初始化（README）", flush=True)

tree_items = []
for i, (rel, full) in enumerate(files):
    with open(full, "rb") as f:
        content = f.read()
    status, blob = request(
        "POST",
        "git/blobs",
        {"content": base64.b64encode(content).decode("ascii"), "encoding": "base64"},
    )
    if status not in (200, 201):
        print(f"blob 失败 {rel}: HTTP {status} {blob}")
        sys.exit(1)
    tree_items.append({"path": rel, "mode": "100644", "type": "blob", "sha": blob["sha"]})
    if (i + 1) % 10 == 0:
        print(f"  blob {i+1}/{len(files)}", flush=True)

status, tree = request("POST", "git/trees", {"tree": tree_items})
assert status in (200, 201), tree
print("tree ok", flush=True)

msg = (
    "legado-rs 0.2.0: rule engine (Rust port) + search scheduler + desktop reader\n\n"
    "- rule engine: line-by-line port of AnalyzeByJSoup/RuleAnalyzer/SourceRule/AnalyzeByRegex,\n"
    "  jsoup :containsOwn(), @js:(boa), @Json:(custom JSONPath), @XPath:(sxd),\n"
    "  ##regex##, @put/@get/{{}}/$1, inline URL options and GBK decoding\n"
    "- scheduler: bounded pool + EWMA latency priority + deadline + early stop + streaming\n"
    "- storage: single-file redb (sources/rss/shelf/rules/toc/content/progress)\n"
    "- desktop: eframe window, runtime CJK fonts, async cover loading\n"
    "- tests: 48 unit + 5 offline fixture regressions on a real book source"
)
status, commit = request(
    "POST",
    "git/commits",
    {"message": msg, "tree": tree["sha"], "parents": [init_sha]},
)
assert status in (200, 201), commit
print("commit ok", flush=True)

# main 已被 README 初始化，这里用 PATCH 快进
status, ref = request("PATCH", "git/refs/heads/main", {"sha": commit["sha"], "force": True})
assert status in (200, 201), ref
print("ref ok -> https://github.com/" + REPO, flush=True)
