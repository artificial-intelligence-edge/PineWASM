#!/usr/bin/env python3
"""A tiny in-memory GitHub API that the policy script reaches through `curl`.

State lives in the JSON file named by FAKE_GH_STATE and is updated in place.
Unknown routes, and paths listed in state["fail"], exit 22 like `curl --fail`.
"""
import json
import os
import re
import sys
from urllib.parse import parse_qs, urlsplit

BOT = {"login": "github-actions[bot]", "id": 41898282, "type": "Bot"}


def main():
    args = sys.argv[1:]
    method, data, url = "GET", None, args[-1]
    for i, a in enumerate(args):
        if a == "--request":
            method = args[i + 1]
        elif a == "--data":
            data = args[i + 1]
    path_file = os.environ["FAKE_GH_STATE"]
    with open(path_file) as f:
        st = json.load(f)
    st.setdefault("calls", []).append(f"{method} {url}")
    parts = urlsplit(url)
    q = {k: v[0] for k, v in parse_qs(parts.query).items()}
    repo = st["repo"]
    prefix = f"/repos/{repo}"
    assert parts.scheme == "https" and parts.netloc == "api.github.com", url
    p = parts.path
    assert p.startswith(prefix), url
    p = p[len(prefix):]
    out = None

    for frag in st.get("fail", []):
        if frag in f"{method} {p}?{parts.query}":
            save(path_file, st)
            sys.exit(22)

    def page(items):
        per, n = int(q.get("per_page", 30)), int(q.get("page", 1))
        return items[(n - 1) * per: n * per]

    m = re.fullmatch(r"/issues/(\d+)/comments", p)
    if m and method == "GET":
        num = m.group(1)
        if num == str(st["records_issue"]):
            reads = st.setdefault("record_reads", 0) + 1
            st["record_reads"] = reads
            delay = st.get("records_hidden_for_reads", 0)
            gone = st.get("records_removed_after_reads")
            items = [] if reads <= delay or (gone is not None and reads > gone) else st["issues"].get(num, [])
        else:
            items = st["issues"].get(num, [])
        out = page(items)
    elif m and method == "POST":
        num = m.group(1)
        body = json.loads(data)["body"]
        st["next_id"] = st.get("next_id", 9000) + 1
        c = {
            "id": st["next_id"], "user": dict(BOT), "body": body,
            "issue_url": f"https://api.github.com/repos/{repo}/issues/{num}",
            "html_url": f"https://github.com/{repo}/{'pull' if any(pr['number'] == int(num) for pr in st['pulls']) else 'issues'}/{num}#issuecomment-{st['next_id']}",
            "created_at": "2026-12-06T08:00:00Z", "updated_at": "2026-12-06T08:00:00Z",
            "performed_via_github_app": {"id": 15368},
        }
        st["issues"].setdefault(num, []).append(c)
        st.setdefault("posted", []).append({"issue": int(num), "body": body})
        out = c
    elif (m := re.fullmatch(r"/issues/comments/(\d+)", p)) and method == "GET":
        cid = int(m.group(1))
        out = st.get("comment_overrides", {}).get(str(cid))
        if out is None:
            for items in st["issues"].values():
                for c in items:
                    if c["id"] == cid:
                        out = c
        if out is None:
            save(path_file, st)
            sys.exit(22)
    elif (m := re.fullmatch(r"/issues/comments/(\d+)", p)) and method == "PATCH":
        cid = int(m.group(1))
        for items in st["issues"].values():
            for c in items:
                if c["id"] == cid:
                    c["body"] = json.loads(data)["body"]
                    c["updated_at"] = "2026-12-06T09:30:00Z"
                    out = c
        st.setdefault("edited", []).append(cid)
    elif (m := re.fullmatch(r"/issues/comments/(\d+)/reactions", p)) and method == "POST":
        st.setdefault("reactions", []).append({"comment": int(m.group(1)), "content": json.loads(data)["content"]})
        out = {}
    elif p == "/pulls" and method == "GET":
        assert q.get("state") == "open"
        out = page([pr for pr in st["pulls"] if pr.get("state", "open") == "open"])
    elif (m := re.fullmatch(r"/pulls/(\d+)", p)) and method == "GET":
        out = next((pr for pr in st["pulls"] if pr["number"] == int(m.group(1))), None)
        if out is None:
            save(path_file, st)
            sys.exit(22)
        reads = st.setdefault("pull_reads", {})
        reads[m.group(1)] = reads.get(m.group(1), 0) + 1
        limit = st.get("pull_override_reads")
        if limit is None or reads[m.group(1)] <= limit:
            out = st.get("pull_overrides", {}).get(m.group(1), out)
    elif (m := re.fullmatch(r"/pulls/(\d+)/commits", p)) and method == "GET":
        out = page(st["commits"].get(m.group(1), []))
    elif (m := re.fullmatch(r"/statuses/([0-9a-f]{40})", p)) and method == "POST":
        d = json.loads(data)
        cap = st.get("status_cap")
        mine = [x for x in st.get("statuses", []) if x["sha"] == m.group(1)]
        if cap is not None and len(mine) >= cap:
            save(path_file, st)
            sys.exit(22)
        st.setdefault("statuses", []).append({"sha": m.group(1), **d})
        out = {}
    elif (m := re.fullmatch(r"/commits/([0-9a-f]{40})/statuses", p)) and method == "GET":
        out = page(list(reversed([x for x in st.get("statuses", []) if x["sha"] == m.group(1)])))
    elif (m := re.fullmatch(r"/commits/([0-9a-f]{40})/status", p)) and method == "GET":
        latest = {}
        for x in st.get("statuses", []):
            if x["sha"] == m.group(1):
                latest[x["context"]] = x
        out = {"state": "pending", "statuses": list(reversed(list(latest.values())))}
    elif (m := re.fullmatch(r"/issues/(\d+)/comments", p)):
        pass
    if out is None:
        save(path_file, st)
        sys.exit(22)
    save(path_file, st)
    sys.stdout.write(json.dumps(out))


def save(path_file, st):
    with open(path_file, "w") as f:
        json.dump(st, f)


if __name__ == "__main__":
    main()
