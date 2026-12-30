"""A fake `gh` for the acceptance tests of #4322. It speaks only `gh api` and emulates a small GitHub.

The state lives in the JSON file named by FAKE_GH_STATE, the call log in the JSONL file named by FAKE_GH_LOG.
Every call is recorded, reads included. The fake refuses what the real `gh` refuses or what the report must not use:
a missing GH_TOKEN (exit 4), any `gh` subcommand but `api` (exit 2), `--jq` and `-q` (exit 2: the report reads JSON
itself, so no jq has to exist on the runner), an unknown flag (exit 2), and a `sub_issue_id` that is not an integer
(HTTP 422, as the real API answers). `sub_issue_id` is the `id` of an issue, never its `number`: the fake gives each
issue an id far from its number, so a mix-up attaches nothing and fails.

Emulated, for the repository o/r:
  GET    /repos/o/r/issues?state&labels&per_page&page   open pull requests included, newest number first
  POST   /repos/o/r/issues                              title, body, labels
  GET    /repos/o/r/issues/N
  GET    /repos/o/r/issues/N/events                     the events named by the state key `events` of the issue
  PATCH  /repos/o/r/issues/N                            title, body, state, state_reason, labels
  POST   /repos/o/r/issues/N/comments                   body
  GET    /repos/o/r/issues/N/sub_issues                 every state
  POST   /repos/o/r/issues/N/sub_issues                 sub_issue_id (integer), replace_parent
  DELETE /repos/o/r/issues/N/sub_issue                  sub_issue_id (integer)
  GET    /repos/o/r/compare/A...B                       total_commits, html_url, status, commits (the state key
                                                        `compare_date` sets the date of each; without it, none)
  GET    /repos/o/r/actions/runs/N                      created_at, from the state key `run_created`
  GET    /repos/o/r/commits/SHA                         the date, from the state key `commit_dates` {SHA: date};
                                                        a commit that it does not name is newer than every close
  GET    /repos/o/r/commits?sha=main&until=T&per_page=1  the newest commit of `commit_dates` at the time T
An issue that has a parent carries `parent_issue_url`. An issue with no parent omits the key, as the list endpoint of
GitHub does.
`--paginate --slurp` returns a list of pages, as `gh` 2.48 and later do. `--paginate` without `--slurp` is refused,
because its output (several JSON arrays in a row) is not one JSON document.
An issue that closes gets `closed_at` from the state key `now`. `since` keeps the issues updated at or after it: at
`updated_at` when a test sets it, else at the close.
An issue lists its `assignees` (logins) and its `events` (names such as `reopened`) when a test sets them.
State keys a test may set: `fail_next` {"POST /issues/N/sub_issues": count} makes that call fail with HTTP 500 count
times; `sub_cap` is the most sub-issues of one parent (GitHub: 100).
`lineage` is the list of commits of one branch, oldest first: a compare of two of them answers `ahead`, `behind` or
`identical`, as GitHub does by the graph and never by a date; a commit outside the list answers HTTP 404. Without a
lineage every compare answers `ahead`. `diverged` is a list of "A...B" pairs that answer `diverged`.
"""

from __future__ import annotations

import json
import os
import re
import sys
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ID_BASE = 7_000_000_000
REPO = "o/r"


def die(code: int, text: str) -> None:
    sys.stderr.write(text + "\n")
    sys.exit(code)


def load(path: str) -> dict:
    p = Path(path)
    return json.loads(p.read_text()) if p.exists() else {}


def blank(state: dict) -> dict:
    state.setdefault("issues", {})
    state.setdefault("parents", {})
    state.setdefault("next", 1)
    state.setdefault("sub_cap", 100)
    state.setdefault("fail_next", {})
    return state


def parse_args(argv: list[str]) -> dict:
    if not argv or argv[0] != "api":
        die(2, f"fake gh: only `gh api` exists here, got {argv[:1]}; use the REST endpoints")
    out = {"method": None, "fields": {}, "input": None, "paginate": False, "slurp": False, "endpoint": None}
    i = 1
    while i < len(argv):
        a = argv[i]
        if a in ("-X", "--method"):
            out["method"] = argv[i + 1].upper()
            i += 2
        elif a in ("-f", "--raw-field", "-F", "--field"):
            key, _, val = argv[i + 1].partition("=")
            typed = a in ("-F", "--field")
            out["fields"][key] = int(val) if typed and re.fullmatch(r"-?\d+", val) else val
            i += 2
        elif a == "--input":
            out["input"] = argv[i + 1]
            i += 2
        elif a == "--paginate":
            out["paginate"] = True
            i += 1
        elif a == "--slurp":
            out["slurp"] = True
            i += 1
        elif a in ("-H", "--header"):
            i += 2
        elif a in ("-q", "--jq", "--template", "-t"):
            die(2, "fake gh: --jq and --template are not available; read the JSON in the report")
        elif a.startswith("-"):
            die(2, f"fake gh: unknown flag {a}")
        elif out["endpoint"] is None:
            out["endpoint"] = a
            i += 1
        else:
            die(2, f"fake gh: unexpected argument {a}")
    if out["endpoint"] is None:
        die(2, "fake gh: no endpoint")
    if out["paginate"] and not out["slurp"]:
        die(2, "fake gh: --paginate without --slurp prints several JSON arrays; use --slurp")
    return out


def updated(issue: dict) -> str:
    return issue.get("updated_at") or issue.get("closed_at") or "9"


def issue_view(state: dict, n: int) -> dict:
    i = state["issues"][str(n)]
    return {
        "id": ID_BASE + n * 13,
        "number": n,
        "title": i["title"],
        "body": i["body"],
        "state": i["state"],
        "state_reason": i.get("state_reason"),
        "closed_at": i.get("closed_at"),
        "labels": [{"name": name} for name in i["labels"]],
        "user": {"login": i.get("user", "github-actions[bot]"), "type": i.get("user_type", "Bot")},
        "comments": len(i.get("comment_list", [])),
        "assignees": [{"login": x} for x in i.get("assignees", [])],
        "html_url": f"https://github.com/{REPO}/issues/{n}",
        **(
            {"parent_issue_url": f"https://api.github.com/repos/{REPO}/issues/{state['parents'][str(n)]}"}
            if str(n) in state.get("parents", {})
            else {}
        ),
        **({"pull_request": {"url": "x"}} if i.get("pr") else {}),
    }


def by_id(state: dict, ident: int) -> int | None:
    for n in state["issues"]:
        if ID_BASE + int(n) * 13 == ident:
            return int(n)
    return None


def fail_if_planned(state: dict, method: str, path: str) -> None:
    key = f"{method} {path}"
    ordinal = state.get("fail_on", {}).get(key, 0)
    if ordinal:
        state["fail_on"][key] = ordinal - 1
        save(state)
        if ordinal == 1:
            die(1, f"gh: Server Error (HTTP 500) for {key}")
    left = state["fail_next"].get(key, 0)
    if left:
        state["fail_next"][key] = left - 1
        save(state)
        die(1, f"gh: Server Error (HTTP 500) for {key}")


def save(state: dict) -> None:
    Path(os.environ["FAKE_GH_STATE"]).write_text(json.dumps(state))


def page_of(items: list, query: dict, args: dict) -> list:
    per = int(query.get("per_page", ["30"])[0])
    if args["paginate"]:
        return [items[k : k + per] for k in range(0, max(len(items), 1), per)] if items else [[]]
    page = int(query.get("page", ["1"])[0])
    return items[(page - 1) * per : page * per]


def handle(args: dict, body: dict) -> object:
    state = blank(load(os.environ["FAKE_GH_STATE"]))
    split = urlsplit(args["endpoint"])
    path = split.path.removeprefix("/")
    query = parse_qs(split.query)
    for k, v in args["fields"].items():
        if (args["method"] or "GET") == "GET":
            query[k] = [str(v)]
    method = args["method"] or ("POST" if (args["fields"] or args["input"]) else "GET")
    prefix = f"repos/{REPO}/"
    if not path.startswith(prefix):
        die(1, f"gh: Not Found (HTTP 404) {path}")
    rest = path.removeprefix(prefix)
    fail_if_planned(state, method, "/" + rest)
    if method == "GET" and rest == "issues":
        want_state = query.get("state", ["open"])[0]
        labels = [x for x in query.get("labels", [""])[0].split(",") if x]
        rows = [
            issue_view(state, int(n))
            for n in sorted(state["issues"], key=int, reverse=True)
            if want_state in ("all", state["issues"][n]["state"])
            and all(label in state["issues"][n]["labels"] for label in labels)
            and updated(state["issues"][n]) >= query.get("since", [""])[0]
        ]
        return page_of(rows, query, args)
    if method == "POST" and rest == "issues":
        for key in ("title", "body"):
            if not isinstance(body.get(key), str):
                die(1, f"gh: Validation Failed (HTTP 422): {key} must be a string")
        if not isinstance(body.get("labels", []), list):
            die(1, "gh: Validation Failed (HTTP 422): labels must be a list")
        n = state["next"]
        state["next"] = n + 1
        state["issues"][str(n)] = {
            "title": body["title"],
            "body": body["body"],
            "state": "open",
            "labels": list(body.get("labels", [])),
            "comment_list": [],
        }
        save(state)
        return issue_view(state, n)
    m = re.fullmatch(r"issues/(\d+)", rest)
    if m:
        n = int(m[1])
        if str(n) not in state["issues"]:
            die(1, "gh: Not Found (HTTP 404)")
        if method == "GET":
            return issue_view(state, n)
        if method == "PATCH":
            issue = state["issues"][str(n)]
            for key in ("title", "body", "labels", "state", "state_reason"):
                if key in body:
                    issue[key] = body[key]
            if "state" in body:
                issue["closed_at"] = state.get("now", "2026-12-17T06:00:00Z") if body["state"] == "closed" else None
            if issue["state"] not in ("open", "closed"):
                die(1, "gh: Validation Failed (HTTP 422): state")
            if issue.get("state_reason") not in (None, "completed", "not_planned", "reopened"):
                die(1, "gh: Validation Failed (HTTP 422): state_reason")
            save(state)
            return issue_view(state, n)
    m = re.fullmatch(r"issues/(\d+)/events", rest)
    if m and method == "GET":
        n = int(m[1])
        if str(n) not in state["issues"]:
            die(1, "gh: Not Found (HTTP 404)")
        return page_of([{"event": e} for e in state["issues"][str(n)].get("events", [])], query, args)
    m = re.fullmatch(r"issues/(\d+)/comments", rest)
    if m and method == "POST":
        n = int(m[1])
        if str(n) not in state["issues"] or not isinstance(body.get("body"), str):
            die(1, "gh: Not Found (HTTP 404)")
        state["issues"][str(n)].setdefault("comment_list", []).append(body["body"])
        save(state)
        return {"id": 1, "body": body["body"]}
    m = re.fullmatch(r"issues/(\d+)/sub_issues", rest)
    if m:
        parent = int(m[1])
        if str(parent) not in state["issues"]:
            die(1, "gh: Not Found (HTTP 404)")
        kids = [int(c) for c, p in state["parents"].items() if p == parent]
        if method == "GET":
            return page_of([issue_view(state, c) for c in sorted(kids)], query, args)
        if method == "POST":
            ident = body.get("sub_issue_id")
            if not isinstance(ident, int) or isinstance(ident, bool):
                die(1, "gh: Validation Failed (HTTP 422): sub_issue_id must be an integer")
            child = by_id(state, ident)
            if child is None:
                die(1, "gh: Not Found (HTTP 404): no issue has that id (sub_issue_id is the id, not the number)")
            if str(child) in state["parents"] and not body.get("replace_parent"):
                die(1, "gh: Validation Failed (HTTP 422): the issue has a parent")
            if len(kids) >= state["sub_cap"]:
                die(1, "gh: Validation Failed (HTTP 422): the parent has the most sub-issues")
            state["parents"][str(child)] = parent
            save(state)
            return issue_view(state, parent)
    m = re.fullmatch(r"issues/(\d+)/sub_issue", rest)
    if m and method == "DELETE":
        parent, ident = int(m[1]), body.get("sub_issue_id")
        child = by_id(state, ident) if isinstance(ident, int) else None
        if child is None or state["parents"].get(str(child)) != parent:
            die(1, "gh: Bad Request (HTTP 400)")
        del state["parents"][str(child)]
        save(state)
        return issue_view(state, parent)
    m = re.fullmatch(r"actions/runs/(\d+)", rest)
    if m and method == "GET":
        return {"id": int(m[1]), "created_at": state.get("run_created", "2026-12-17T03:17:42Z")}
    if method == "GET" and rest == "commits":
        if query.get("sha") != ["main"] or query.get("per_page") != ["1"]:
            die(1, "gh: the fake lists only the newest commit of main")
        dates = {date: sha for sha, date in state.get("commit_dates", {}).items() if date <= query["until"][0]}
        return [{"sha": dates[max(dates)]}] if dates else []
    m = re.fullmatch(r"commits/(\w+)", rest)
    if m and method == "GET":
        date = state.get("commit_dates", {}).get(m[1], "2026-12-31T00:00:00Z")
        return {"sha": m[1], "commit": {"committer": {"date": date}}}
    m = re.fullmatch(r"compare/(.+)\.\.\.(.+)", rest)
    if m and method == "GET":
        total = state.get("compare_total", 7)
        # `compare_date` is the commit date of the newest commit; the list holds every commit, as GitHub does under 250
        commits = (
            [{"commit": {"committer": {"date": state["compare_date"]}}}] * total if "compare_date" in state else []
        )
        return {
            "status": compare_status(state, m[1], m[2]),
            "total_commits": total,
            "commits": commits,
            "html_url": f"https://github.com/{REPO}/compare/{m[1]}...{m[2]}",
        }
    die(1, f"gh: Not Found (HTTP 404) {method} {rest}: the fake does not emulate it")
    return None


def compare_status(state: dict, low: str, high: str) -> str:
    line = state.get("lineage")
    if f"{low}...{high}" in state.get("diverged", []):
        return "diverged"
    if low == high:
        return "identical"
    if line is None:
        return "ahead"
    if low not in line or high not in line:
        die(1, "gh: Not Found (HTTP 404): no commit of that name")
    return "ahead" if line.index(low) < line.index(high) else "behind"


def main() -> None:
    if not os.environ.get("GH_TOKEN"):
        die(4, "fake gh: GH_TOKEN is not set; the job must hand the workflow token to gh")
    args = parse_args(sys.argv[1:])
    body: dict = dict(args["fields"]) if (args["method"] or "") != "GET" else {}
    if args["input"]:
        raw = sys.stdin.read() if args["input"] == "-" else Path(args["input"]).read_text()
        body = json.loads(raw)
    split = urlsplit(args["endpoint"])
    entry = {
        "method": args["method"] or ("POST" if (args["fields"] or args["input"]) else "GET"),
        "path": "/" + split.path.removeprefix("/").removeprefix(f"repos/{REPO}/"),
        "query": parse_qs(split.query),
        "input": body,
    }
    with open(os.environ["FAKE_GH_LOG"], "a", encoding="utf-8") as log:
        log.write(json.dumps(entry) + "\n")
    result = handle(args, body)
    if args["paginate"] and args["slurp"] and isinstance(result, list) and result and not isinstance(result[0], list):
        result = [result]
    sys.stdout.write(json.dumps(result))


if __name__ == "__main__":
    main()
