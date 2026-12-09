"""Scenario tests for the contributor agreement workflow.

Runs the exact `run:` script from `.github/workflows/contributor-policy.yml`
under bash 5 with a fake `curl` that serves an in-memory GitHub API
(`contributor_policy_fake_api.py`), and a `jq` shim that enforces Linux's
128 KiB limit on a single command-line argument.

The scenarios run against a copy of the script whose records issue is 2 and
whose maintainer is a placeholder, so the maintainer account is judged
like any contributor. `RealConstants` checks the reviewed constants of the
workflow itself.
"""
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
WORKFLOW = HERE.parent / "workflows" / "contributor-policy.yml"
AGREEMENT = ROOT / "CLA.md"
FAKE_API = HERE / "contributor_policy_fake_api.py"
REPO = "artificial-intelligence-edge/PineWASM"
REPO_ID = 1470159731
MAINTAINER = {"login": "jdehorty", "id": 77113505}


def constant(name):
    found = re.findall(rf"^          readonly {name}=(.*)$", WORKFLOW.read_text(), re.M)
    if len(found) != 1:
        raise ValueError(f"missing or repeated constant: {name}")
    return found[0].strip("'")


def find_bash():
    """A bash of version 5 or later, or None."""
    for candidate in (os.environ.get("PINEWASM_POLICY_BASH"), "/opt/homebrew/bin/bash",
                      "/usr/local/bin/bash", shutil.which("bash"), "/bin/bash"):
        if not candidate or not os.path.exists(candidate):
            continue
        r = subprocess.run([candidate, "-c", "echo ${BASH_VERSINFO[0]}"], capture_output=True, text=True)
        if r.returncode == 0 and r.stdout.strip().isdigit() and int(r.stdout) >= 5:
            return candidate
    return None


BASH = find_bash()
JQ = shutil.which("jq")
SHA256 = constant("AGREEMENT_SHA256")
SENTENCE = "I have read the PineWASM Contributor License Agreement, version 1.0, and I agree to it."
BOT = {"login": "github-actions[bot]", "id": 41898282, "type": "Bot"}
ALICE = {"login": "alice", "id": 101, "type": "User"}
BOB = {"login": "bob", "id": 202, "type": "User"}
SHA_A = "a" * 40
SHA_B = "b" * 40
PAD = "x" * 20000  # real pull request objects are about 19 KB


def real_script_text():
    lines = WORKFLOW.read_text().splitlines()
    if lines.count("        run: |") != 1:
        raise ValueError("the workflow must have exactly one run script")
    start = lines.index("        run: |")
    body = []
    for line in lines[start + 1:]:
        if line and not line.startswith(" " * 10):
            break
        body.append(line[10:] if line else "")
    return "\n".join(body) + "\n"


def script_text():
    """The run script with the scenario fixtures' records issue and maintainer."""
    text = real_script_text()
    for name, value in (("RECORDS_ISSUE", "2"),
                        ("MAINTAINER_LOGIN", "'maintainer-placeholder'"), ("MAINTAINER_ID", "0")):
        text, n = re.subn(rf"^readonly {name}=.*$", f"readonly {name}={value}", text, flags=re.M)
        if n != 1:
            raise ValueError(f"missing or repeated constant: {name}")
    return text


def record(user, comment_id=500, version="1.0", sha=SHA256, author=BOT, extra="", edited=False):
    body = (f"<!-- pinewasm-cla-record v1 version={version} text_sha256={sha} "
            f"user_id={user['id']} comment_id={comment_id} -->\n"
            f"Recorded: @{user['login']} accepted the PineWASM Contributor License Agreement, "
            f"version {version}, on 2026-12-06 (https://github.com/{REPO}/pull/5#issuecomment-{comment_id}).{extra}")
    return {"id": comment_id + 10000, "user": dict(author), "body": body,
            "issue_url": f"https://api.github.com/repos/{REPO}/issues/2",
            "created_at": "2026-12-06T08:00:00Z",
            "updated_at": "2026-12-06T09:00:00Z" if edited else "2026-12-06T08:00:00Z",
            "padding": PAD[:2000]}


def sign_comment(user, cid=700, body=SENTENCE, app=None, number=5):
    """An acceptance comment on pull request `number`."""
    return {"id": cid, "user": dict(user), "body": body,
            "issue_url": f"https://api.github.com/repos/{REPO}/issues/{number}",
            "html_url": f"https://github.com/{REPO}/pull/{number}#issuecomment-{cid}",
            "created_at": "2026-12-06T07:00:00Z", "performed_via_github_app": app}


def pull(number, user, sha, head_repo=REPO_ID, base="main"):
    return {"number": number, "state": "open", "user": dict(user), "body": PAD,
            "head": {"sha": sha, "repo": {"id": head_repo, "owner": {"id": 77113505 if head_repo == REPO_ID else user["id"]}}},
            "base": {"repo": {"id": REPO_ID}, "ref": base}}


def commits_by(head, *users, message="Change"):
    """Commits in order; the last one is the pull request head."""
    out = [{"sha": f"{i:040x}", "author": (dict(u) if u else None), "padding": PAD[:3000],
            "commit": {"message": message}}
           for i, u in enumerate(users, 1)]
    out[-1]["sha"] = head
    return out


def fresh_state():
    return {"repo": REPO, "records_issue": 2, "issues": {"1": [], "2": []}, "pulls": [], "commits": {}}


@unittest.skipUnless(
    (BASH and JQ) or os.environ.get("GITHUB_ACTIONS") == "true",
    "needs bash 5 and jq; set PINEWASM_POLICY_BASH to a bash 5 binary",
)
class Bot(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(BASH, "bash 5 is required")
        self.assertIsNotNone(JQ, "jq is required")
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        bindir = self.dir / "bin"
        bindir.mkdir()
        curl = bindir / "curl"
        curl.write_text(f"#!/bin/sh\nexec python3 -B {FAKE_API} \"$@\"\n")
        curl.chmod(curl.stat().st_mode | stat.S_IEXEC)
        # Reject any single argument over Linux's MAX_ARG_STRLEN (128 KiB), as
        # execve would.
        (bindir / "jq").write_text(
            "#!/bin/sh\nfor a in \"$@\"; do\n"
            "  if [ \"${#a}\" -gt 131072 ]; then echo \"jq shim: argument too long\" >&2; exit 126; fi\n"
            f"done\nexec {JQ} \"$@\"\n")
        (bindir / "jq").chmod(0o755)
        (bindir / "sleep").write_text("#!/bin/sh\nexit 0\n")
        (bindir / "sleep").chmod(0o755)
        self.bindir = bindir
        self.state = fresh_state()
        self.script = script_text()

    def run_bot(self, event_name, event, actor="jdehorty", ref="refs/heads/main", script=None, refusal=None):
        sp = self.dir / "state.json"
        sp.write_text(json.dumps(self.state))
        ep = self.dir / "event.json"
        ep.write_text(json.dumps(event))
        env = {
            "PATH": f"{self.bindir}:/usr/bin:/bin",
            "FAKE_GH_STATE": str(sp), "GH_TOKEN": "t", "GITHUB_EVENT_PATH": str(ep),
            "GITHUB_EVENT_NAME": event_name, "GITHUB_REPOSITORY": REPO,
            "GITHUB_REPOSITORY_ID": str(REPO_ID), "GITHUB_API_URL": "https://api.github.com",
            "GITHUB_SERVER_URL": "https://github.com", "GITHUB_RUN_ID": "1",
            "GITHUB_REF": ref, "GITHUB_ACTOR": actor, "GITHUB_TRIGGERING_ACTOR": actor,
            "PWNED": str(self.dir / "pwned"),
        }
        r = subprocess.run([BASH, "-c", script or self.script], env=env, capture_output=True, text=True)
        self.state = json.loads(sp.read_text())
        self.assertNotIn("argument too long", r.stderr)
        if refusal:
            self.assertIn(f"::error::{refusal}", r.stderr)
        else:
            self.assertNotIn("::error::unexpected", r.stderr)
        return r

    def statuses(self, sha=None):
        return [s for s in self.state.get("statuses", []) if sha is None or s["sha"] == sha]

    def states(self, sha):
        return [s["state"] for s in self.statuses(sha)]

    def last_state(self, sha):
        s = self.states(sha)
        return s[-1] if s else None

    def pr_event(self, pr, action="opened", **extra):
        if action == "synchronize":
            extra.setdefault("before", "c" * 40)
        return {"action": action, "pull_request": {"number": pr["number"], "head": {"sha": pr["head"]["sha"]}}, **extra}

    def sign_event(self, c, number=5):
        return {"action": "created", "issue": {"number": number, "pull_request": {"url": "x"}},
                "comment": {"id": c["id"], "user": c["user"], "body": c["body"]}}

    def nudges(self, number):
        return [p for p in self.state.get("posted", []) if p["issue"] == number]

    def setup_pr(self, number, user, sha, *commit_users, signed=(), head_repo=REPO_ID, base="main", message="Change"):
        pr = pull(number, user, sha, head_repo, base)
        self.state["pulls"].append(pr)
        self.state["commits"][str(number)] = commits_by(sha, *(commit_users or (user,)), message=message)
        self.state["issues"]["2"] += [record(u, comment_id=500 + i) for i, u in enumerate(signed)]
        return pr

    # ---- pull request decisions ------------------------------------------
    def test_unsigned_author_fails_and_details_open_the_contributing_guide(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["failure"])
        self.assertEqual(self.statuses(SHA_A)[0]["target_url"],
                         f"https://github.com/{REPO}/blob/main/CONTRIBUTING.md#outside-contributions")
        self.assertEqual(len(self.nudges(5)), 1)

    def test_signed_author_from_a_fork_passes(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, ALICE, signed=[ALICE], head_repo=999)
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["success"])
        self.assertEqual(self.nudges(5), [])

    def test_repeating_the_same_decision_writes_no_new_status(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        self.assertEqual(self.states(SHA_A), ["success"])

    def test_unsigned_commit_author_inside_signed_pr_fails(self):
        pr = self.setup_pr(5, ALICE, SHA_A, BOB, ALICE, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])
        self.assertIn("Every commit author", self.statuses(SHA_A)[0]["description"])

    def test_unlinked_commit_author_fails_with_its_own_message(self):
        pr = self.setup_pr(5, ALICE, SHA_A, None, ALICE, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])
        self.assertIn("not linked", self.statuses(SHA_A)[0]["description"])

    def test_commit_list_for_another_head_never_passes(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["commits"]["5"][-1]["sha"] = SHA_B
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_malformed_commit_list_never_passes(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["commits"]["5"] = ["not-an-object"]
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertNotIn("success", self.states(SHA_A))
        self.assertNotEqual(r.returncode, 0)

    def test_copying_a_signers_commit_locks_nobody_out(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        b = self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(b))
        self.run_bot("pull_request_target", self.pr_event(a, "synchronize"))
        self.assertEqual(self.states(SHA_A), ["success"])

    def test_closing_the_signers_pr_turns_the_copy_red(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(a))
        self.state["pulls"][0]["state"] = "closed"
        r = self.run_bot("pull_request_target", self.pr_event(a, "closed"))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["success", "failure"])

    def test_closing_the_last_pr_writes_nothing(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["pulls"][0]["state"] = "closed"
        r = self.run_bot("pull_request_target", self.pr_event(a, "closed"))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.statuses(), [])

    def test_copy_still_fails_when_the_commits_are_unsigned(self):
        self.setup_pr(5, ALICE, SHA_A, BOB, signed=[ALICE])
        b = self.setup_pr(6, BOB, SHA_A, BOB)
        self.run_bot("pull_request_target", self.pr_event(b))
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_signed_pr_on_the_second_page_is_found(self):
        b = self.setup_pr(5, BOB, SHA_A, ALICE)
        for n in range(1, 101):
            self.setup_pr(100 + n, BOB, f"{n:040x}")
        self.setup_pr(6, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(b))
        self.assertEqual(self.states(SHA_A), ["success"])

    def test_pr_into_another_branch_fails(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], base="dev")
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])
        self.assertIn("must target main", self.statuses(SHA_A)[0]["description"])

    def test_pr_into_another_branch_cannot_veto_main(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        b = self.setup_pr(6, BOB, SHA_A, BOB, base="dev")
        self.run_bot("pull_request_target", self.pr_event(b))
        self.run_bot("pull_request_target", self.pr_event(a, "synchronize"))
        self.assertEqual(self.states(SHA_A), ["success"])

    def test_draft_by_a_signer_cannot_vouch_for_a_copy(self):
        self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["pulls"][0]["draft"] = True
        b = self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(b))
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_signers_own_draft_fails_until_ready(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["pulls"][0]["draft"] = True
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Draft", self.statuses(SHA_A)[-1]["description"])
        self.state["pulls"][0]["draft"] = False
        self.run_bot("pull_request_target", self.pr_event(pr, "ready_for_review"))
        self.assertEqual(self.states(SHA_A), ["failure", "success"])

    def test_slow_run_cannot_outlive_a_close_or_draft(self):
        for field, value, action in [("state", "closed", "closed"), ("draft", True, "converted_to_draft")]:
            with self.subTest(action):
                self.state = fresh_state()
                a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
                self.setup_pr(6, BOB, SHA_A, ALICE)
                stale = json.loads(json.dumps(a))
                self.run_bot("pull_request_target", self.pr_event(a))
                self.state["pulls"][0][field] = value
                self.run_bot("pull_request_target", self.pr_event(a, action))
                self.assertEqual(self.last_state(SHA_A), "failure")
                # A slow run whose first look predates the change finishes last.
                self.state.update(pull_overrides={"5": stale}, pull_reads={}, pull_override_reads=1)
                self.run_bot("pull_request_target", self.pr_event(a, "opened"))
                self.assertEqual(self.last_state(SHA_A), "failure")

    def test_failed_read_in_a_close_run_withdraws_the_success(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(a))
        self.state["fail"] = ["GET /pulls/5?"]
        r = self.run_bot("pull_request_target", self.pr_event(a, "closed"))
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.last_state(SHA_A), "error")

    def test_converting_to_draft_withdraws_the_success(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.state["pulls"][0]["draft"] = True
        self.run_bot("pull_request_target", self.pr_event(pr, "converted_to_draft"))
        self.assertEqual(self.states(SHA_A), ["success", "failure"])

    def test_branch_in_someone_elses_fork_fails(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], head_repo=999)
        self.state["pulls"][0]["head"]["repo"]["owner"]["id"] = BOB["id"]
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])
        self.assertIn("own fork", self.statuses(SHA_A)[0]["description"])

    def test_deleted_fork_fails(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], head_repo=999)
        self.state["pulls"][0]["head"]["repo"] = None
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_quick_second_push_still_rechecks_the_first_commit(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(a))
        sha_c = "c" * 40
        self.state["pulls"][0]["head"]["sha"] = sha_c  # already moved past B
        self.state["commits"]["5"][-1]["sha"] = sha_c
        r = self.run_bot("pull_request_target", {"action": "synchronize", "before": SHA_A,
                                                 "pull_request": {"number": 5, "head": {"sha": SHA_B}}})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["success", "failure"])
        self.assertEqual(self.states(SHA_B), [])

    def test_close_counts_even_when_the_list_still_shows_the_pr(self):
        a = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.setup_pr(6, BOB, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(a))
        self.run_bot("pull_request_target", self.pr_event(a, "closed"))  # list still says open
        self.assertEqual(self.states(SHA_A), ["success", "failure"])

    def test_push_event_without_a_previous_commit_is_refused(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        r = self.run_bot("pull_request_target", self.pr_event(pr, "synchronize", before="nope"),
                         refusal="invalid push event")
        self.assertNotEqual(r.returncode, 0)

    # ---- co-authors ---------------------------------------------------------
    def test_coauthors(self):
        cases = {
            "signed noreply co-author": ("Fix\n\nCo-authored-by: Alice <101+alice@users.noreply.github.com>", "success"),
            "unsigned noreply co-author": ("Fix\n\nCo-authored-by: Bob <202+bob@users.noreply.github.com>", "failure"),
            "lower case trailer": ("Fix\n\nco-authored-by: Bob <202+bob@users.noreply.github.com>", "failure"),
            "plain email": ("Fix\n\nCo-authored-by: Bob <bob@example.com>", "noreply"),
            "old noreply without id": ("Fix\n\nCo-authored-by: Bob <bob@users.noreply.github.com>", "failure"),
            "unsigned address first": ("Fix\n\nCo-authored-by: C <303+carol@users.noreply.github.com>, A <101+alice@users.noreply.github.com>", "failure"),
            "plain email in the name": ("Fix\n\nCo-authored-by: carol@example.com <101+alice@users.noreply.github.com>", "failure"),
            "space before colon": ("Fix\n\nCo-authored-by : Bob <202+bob@users.noreply.github.com>", "failure"),
            "bare carriage return": ("Fix\rCo-authored-by: Bob <202+bob@users.noreply.github.com>", "failure"),
            "line separator": ("Fix\u2028Co-authored-by: Bob <202+bob@users.noreply.github.com>", "failure"),
            "signed co-author after a line separator": ("Fix\u2028Co-authored-by: Alice <101+alice@users.noreply.github.com>", "success"),
            "signed co-author upper case": ("Fix\n\nCO-AUTHORED-BY: Alice <101+alice@users.noreply.github.com>", "success"),
            "two addresses on one line": ("Fix\n\nCo-authored-by: A <101+alice@users.noreply.github.com> <202+bob@users.noreply.github.com>", "failure"),
            "no co-author": ("Fix\n\nSigned-off-by: Alice <a@example.com>", "success"),
        }
        for name, (message, want) in cases.items():
            with self.subTest(name):
                self.state = fresh_state()
                pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], message=message.replace("\\n", "\n"))
                r = self.run_bot("pull_request_target", self.pr_event(pr))
                self.assertEqual(r.returncode, 0, r.stderr)
                if want == "noreply":
                    self.assertEqual(self.states(SHA_A), ["failure"])
                    self.assertIn("users.noreply.github.com", self.statuses(SHA_A)[0]["description"])
                else:
                    self.assertEqual(self.states(SHA_A), [want])

    def test_many_large_pull_requests_do_not_break_the_check(self):
        for n in range(1, 31):
            self.setup_pr(100 + n, BOB, f"{n:040x}")
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["issues"]["2"] += [record({"login": f"u{i}", "id": 1000 + i}, comment_id=900 + i) for i in range(150)]
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["success"])

    def test_bot_and_organization_authors_fail(self):
        for i, user in enumerate([dict(BOT), {"login": "org", "id": 303, "type": "Organization"}]):
            self.state = fresh_state()
            sha = f"{i + 1:x}" * 40
            pr = self.setup_pr(7, user, sha, signed=[user])
            self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
            self.assertEqual(self.states(sha), ["failure"], user)

    def test_stale_event_writes_nothing(self):
        self.setup_pr(5, ALICE, SHA_B, signed=[ALICE])
        r = self.run_bot("pull_request_target", {"action": "synchronize", "before": "c" * 40, "pull_request": {"number": 5, "head": {"sha": SHA_A}}})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.statuses(), [])

    def test_base_change_is_rechecked_but_other_edits_are_ignored(self):
        pr = self.setup_pr(5, ALICE, SHA_A, BOB, ALICE, signed=[ALICE])
        r = self.run_bot("pull_request_target", self.pr_event(pr, "edited", changes={"title": {"from": "x"}}))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.statuses(), [])
        self.run_bot("pull_request_target", self.pr_event(pr, "edited", changes={"base": {"ref": {"from": "dev"}}}))
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_api_failure_never_leaves_success(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["success"])
        self.state["fail"] = ["GET /pulls/5/commits"]
        r = self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.last_state(SHA_A), "error")

    def test_failed_status_write_marks_the_remaining_commits_error(self):
        self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.setup_pr(6, ALICE, SHA_B)
        self.run_bot("workflow_dispatch", {})
        self.assertEqual(self.states(SHA_A), ["success"])
        self.assertEqual(self.states(SHA_B), ["success"])
        self.state["issues"]["2"] = []
        self.state["fail"] = [f"POST /statuses/{SHA_A}"]
        r = self.run_bot("workflow_dispatch", {})
        self.assertNotEqual(r.returncode, 0)
        self.assertIn(self.last_state(SHA_B), ("failure", "error"))

    def test_no_success_near_the_status_limit(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["statuses"] = [{"sha": SHA_A, "state": "failure", "description": str(i),
                                   "context": "Contributor acceptance policy"} for i in range(900)]
        self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
        self.assertEqual(self.last_state(SHA_A), "failure")
        self.assertIn("too many status updates", self.statuses(SHA_A)[-1]["description"])

    def test_empty_or_oversized_commit_lists_fail(self):
        for commits in ([], None):
            with self.subTest(len(commits or "x" * 260)):
                self.state = fresh_state()
                pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
                self.state["commits"]["5"] = commits if commits is not None else commits_by(SHA_A, *([ALICE] * 260))
                self.run_bot("pull_request_target", self.pr_event(pr))
                self.assertEqual(self.states(SHA_A), ["failure"])
                want = "cannot be verified" if commits == [] else "Too many commits"
                self.assertIn(want, self.statuses(SHA_A)[0]["description"])

    def test_pr_against_another_repository_never_passes(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["pull_overrides"] = {"5": dict(pr, base={"repo": {"id": 999}, "ref": "main"})}
        r = self.run_bot("pull_request_target", self.pr_event(pr), refusal="unexpected base repository")
        self.assertNotEqual(r.returncode, 0)
        self.assertNotIn("success", self.states(SHA_A))

    def test_record_list_over_the_cap_fails_closed(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["issues"]["2"] += [record(BOB, comment_id=i) for i in range(1, 5001)]
        r = self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.states(SHA_A), ["error"])

    def test_late_record_corrects_the_failure(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["records_hidden_for_reads"] = 1
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["failure", "success"])
        self.assertEqual(self.nudges(5), [])

    def test_revocation_during_the_run_corrects_the_success(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["records_removed_after_reads"] = 1
        self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
        self.assertEqual(self.states(SHA_A), ["success", "failure"])

    # ---- forged or invalid records ---------------------------------------
    def test_forged_records_are_ignored(self):
        cases = {
            "user wrote it": record(ALICE, author=ALICE),
            "other bot login": record(ALICE, author={"login": "evil[bot]", "id": 41898282, "type": "Bot"}),
            "right login wrong id": record(ALICE, author={"login": "github-actions[bot]", "id": 1, "type": "Bot"}),
            "old version": record(ALICE, version="0.9"),
            "other text hash": record(ALICE, sha="0" * 64),
            "trailing text": record(ALICE, extra="\nand more"),
            "trailing newline": record(ALICE, extra="\n"),
            "edited after posting": record(ALICE, edited=True),
            "bot login and id but user type": record(ALICE, author={"login": "github-actions[bot]", "id": 41898282, "type": "User"}),
        }
        lead = record(ALICE)
        lead["body"] = "x\n" + lead["body"]
        cases["text before marker"] = lead
        for name, rec in cases.items():
            with self.subTest(name):
                self.state = fresh_state()
                pr = self.setup_pr(5, ALICE, SHA_A)
                self.state["issues"]["2"] = [rec]
                r = self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"))
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertEqual(self.states(SHA_A), ["failure"])

    # ---- signing -----------------------------------------------------------
    def sign(self, comment, override=None, **run):
        """Posts `comment` on pull request 5, opening one by Alice if none is open."""
        if not any(pr["number"] == 5 for pr in self.state["pulls"]):
            self.setup_pr(5, ALICE, SHA_A)
        self.state["issues"]["5"] = [comment]
        if override:
            self.state["comment_overrides"] = {str(comment["id"]): override}
        return self.run_bot("issue_comment", self.sign_event(comment), **run)

    def records(self):
        return [p for p in self.state.get("posted", []) if p["issue"] == 2]

    def assert_rejected(self, r):
        # Only a near miss of the sentence gets a reaction, and never a +1.
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.records(), [])
        self.assertIn(self.state.get("reactions", []), ([], [{"comment": 700, "content": "confused"}]))

    def test_signing_records_and_turns_own_prs_green(self):
        self.setup_pr(5, ALICE, SHA_A, head_repo=999)
        self.setup_pr(6, BOB, SHA_B)
        r = self.sign(sign_comment(ALICE))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(len(self.records()), 1)
        self.assertIn("user_id=101 comment_id=700", self.records()[0]["body"])
        self.assertEqual(self.state["reactions"], [{"comment": 700, "content": "+1"}])
        self.assertEqual(self.states(SHA_A), ["success"])
        self.assertEqual(self.states(SHA_B), [])

    def test_signing_again_records_nothing_new(self):
        self.setup_pr(5, ALICE, SHA_A)
        self.sign(sign_comment(ALICE))
        statuses_before = len(self.statuses())
        r = self.run_bot("issue_comment", self.sign_event(sign_comment(ALICE)))
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(len(self.records()), 1)
        self.assertEqual(len(self.statuses()), statuses_before)

    def test_harmless_formatting_is_accepted(self):
        for body in [SENTENCE + "\r\n", "  " + SENTENCE, SENTENCE.replace(" ", "  "),
                     SENTENCE.replace("read", "re​ad"), SENTENCE.replace(" ", " ", 2)]:
            with self.subTest(repr(body)):
                self.state = fresh_state()
                r = self.sign(sign_comment(ALICE, body=body))
                self.assertEqual(r.returncode, 0, r.stderr)
                self.assertEqual(len(self.records()), 1)

    def test_wrong_sentences_are_rejected_with_a_reaction(self):
        for body in [SENTENCE[:-1], SENTENCE.lower(), "> " + SENTENCE, SENTENCE + " Not really.",
                     SENTENCE.replace("1.0", "1.1"), "`" + SENTENCE + "`",
                     SENTENCE.replace("a", "а", 1), "I agree"]:
            with self.subTest(repr(body)):
                self.state = fresh_state()
                self.assert_rejected(self.sign(sign_comment(ALICE, body=body)))

    def test_event_cannot_claim_someone_elses_comment(self):
        self.assert_rejected(self.sign(sign_comment(ALICE), override=sign_comment(BOB)))

    def test_comment_edited_away_before_the_run_is_rejected(self):
        self.assert_rejected(self.sign(sign_comment(ALICE), override=sign_comment(ALICE, body="I do not agree.")))

    def test_comment_posted_by_an_app_for_a_user_is_rejected(self):
        self.assert_rejected(self.sign(sign_comment(ALICE, app={"id": 1234})))

    def test_comment_by_a_non_user_is_rejected(self):
        c = sign_comment(ALICE)
        self.assert_rejected(self.sign(c, override=dict(c, user=dict(ALICE, type="Bot"))))

    def test_unexpected_comment_url_records_nothing(self):
        c = sign_comment(ALICE)
        r = self.sign(c, override=dict(c, html_url="https://evil.example/x"), refusal="unexpected comment URL")
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.records(), [])

    def test_comment_on_another_issue_is_rejected(self):
        c = sign_comment(ALICE)
        self.assert_rejected(self.sign(c, override=dict(c, issue_url=f"https://api.github.com/repos/{REPO}/issues/3")))

    def test_hostile_text_is_never_executed(self):
        evil = '$(touch "$PWNED")`touch "$PWNED"`"; touch "$PWNED"; # agree ::error::x'
        self.assert_rejected(self.sign(sign_comment(ALICE, body=evil)))
        self.assertFalse((self.dir / "pwned").exists())
        self.state = fresh_state()
        r = self.sign(sign_comment({"login": "a$(touch x)", "id": 101, "type": "User"}))
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.records(), [])

    # ---- maintainer actions ---------------------------------------------
    def test_revocation_and_recheck_turn_prs_red(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.state["issues"]["2"] = []
        r = self.run_bot("workflow_dispatch", {})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.states(SHA_A), ["success", "failure"])

    def test_version_bump_invalidates_old_records(self):
        self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        bumped = self.script.replace("AGREEMENT_VERSION='1.0'", "AGREEMENT_VERSION='1.1'")
        self.run_bot("push", {}, script=bumped)
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_version_bump_updates_existing_notices(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        bob_pr = self.setup_pr(6, BOB, SHA_B, signed=[BOB])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("version 1.0, and I agree", self.notice(5))
        bumped = self.script.replace("AGREEMENT_VERSION='1.0'", "AGREEMENT_VERSION='1.1'")
        self.run_bot("push", {}, script=bumped)
        self.assertIn("version 1.1, and I agree", self.notice(5))
        self.assertNotIn("version 1.0", self.notice(5))
        # Bob's old acceptance no longer counts, so he is now asked too.
        self.assertEqual(self.states(SHA_B), ["failure"])
        self.assertIn("version 1.1, and I agree", self.notice(6))
        self.assertIsNotNone(bob_pr)

    def test_failed_record_read_during_a_recheck_withdraws_old_successes(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["success"])
        bumped = self.script.replace("AGREEMENT_VERSION='1.0'", "AGREEMENT_VERSION='1.1'")
        self.state["fail"] = ["GET /issues/2/comments"]
        r = self.run_bot("push", {}, script=bumped)
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.last_state(SHA_A), "error")

    def test_recheck_of_passing_pull_requests_posts_no_notice(self):
        self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("push", {})
        self.assertEqual(self.states(SHA_A), ["success"])
        self.assertIsNone(self.notice(5))

    def test_version_bump_changes_the_sentence_too(self):
        bumped = self.script.replace("AGREEMENT_VERSION='1.0'", "AGREEMENT_VERSION='1.1'")
        self.sign(sign_comment(ALICE), script=bumped)
        self.assertEqual(self.records(), [])

    def test_dispatch_by_anyone_else_or_off_main_does_nothing(self):
        self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        for actor, ref in [("mallory", "refs/heads/main"), ("jdehorty", "refs/heads/feature")]:
            r = self.run_bot("workflow_dispatch", {}, actor=actor, ref=ref)
            self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.statuses(), [])

    def test_maintainer_route_only_for_exact_identity_and_own_repo(self):
        script = self.script.replace("MAINTAINER_LOGIN='maintainer-placeholder'", "MAINTAINER_LOGIN='boss'") \
                            .replace("MAINTAINER_ID=0", "MAINTAINER_ID=42")
        boss = {"login": "boss", "id": 42, "type": "User"}
        cases = [(boss, REPO_ID, "success"), (boss, 999, "failure"),
                 ({"login": "boss", "id": 43, "type": "User"}, REPO_ID, "failure")]
        for i, (user, head, want) in enumerate(cases):
            self.state = fresh_state()
            sha = f"{i + 1:x}" * 40
            pr = self.setup_pr(9, user, sha, head_repo=head)
            self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"), script=script)
            self.assertEqual(self.states(sha), [want], (user, head))

    def test_maintainer_pull_request_still_needs_every_commit_author(self):
        script = self.script.replace("MAINTAINER_LOGIN='maintainer-placeholder'", "MAINTAINER_LOGIN='boss'") \
                            .replace("MAINTAINER_ID=0", "MAINTAINER_ID=42")
        boss = {"login": "boss", "id": 42, "type": "User"}
        cases = [((boss, boss), (), "success"),
                 ((boss, ALICE), (), "failure"),
                 ((ALICE, boss), (ALICE,), "success")]
        for i, (authors, signed, want) in enumerate(cases):
            self.state = fresh_state()
            sha = f"{i + 4:x}" * 40
            pr = self.setup_pr(9, boss, sha, *authors, signed=signed)
            self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"), script=script)
            self.assertEqual(self.states(sha), [want], authors)
        # The maintainer's own draft is not held back.
        self.state = fresh_state()
        pr = self.setup_pr(9, boss, "7" * 40)
        self.state["pulls"][0]["draft"] = True
        self.run_bot("pull_request_target", self.pr_event(pr, "synchronize"), script=script)
        self.assertEqual(self.states("7" * 40), ["success"])

    # ---- pull request notices and signing on the pull request ----------------
    def pr_sign_comment(self, user, number, cid=800, body=SENTENCE):
        return sign_comment(user, cid=cid, body=body, number=number)

    def pr_sign(self, c, number, refusal=None):
        self.state["issues"].setdefault(str(number), []).append(c)
        return self.run_bot("issue_comment", self.sign_event(c, number), refusal=refusal)

    def notice(self, number):
        mine = [c for c in self.state["issues"].get(str(number), [])
                if c["user"] == BOT and c["body"].startswith("<!-- contributor-policy-notice -->")]
        self.assertLessEqual(len(mine), 1)
        return mine[0]["body"] if mine else None

    def test_notice_tells_the_contributor_what_to_post(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB,
                           message=f"Change\n\nCo-authored-by: Carol <303+carol@users.noreply.github.com>")
        self.run_bot("pull_request_target", self.pr_event(pr))
        body = self.notice(5)
        self.assertIn("```text\n" + SENTENCE + "\n```", body)
        self.assertIn("Still needed from: @alice, `bob`, the co-author with GitHub account ID 303\n", body)
        self.assertIn(f"https://github.com/{REPO}/blob/main/CLA.md", body)
        self.assertIn("bot's comment on the pull request", self.statuses(SHA_A)[0]["description"])

    def test_notice_lists_only_people_still_missing(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Still needed from: `bob`\n", self.notice(5))

    def test_unchanged_notice_is_not_posted_or_edited_again(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        self.assertEqual(len(self.nudges(5)), 1)
        self.assertEqual(self.state.get("edited", []), [])

    def test_notices_written_by_anyone_else_are_ignored(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        fake = {"id": 55, "user": dict(ALICE), "body": "<!-- contributor-policy-notice -->\nAll fine.",
                "issue_url": "x", "html_url": "x", "created_at": "t", "updated_at": "t"}
        self.state["issues"]["5"] = [fake]
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(len(self.nudges(5)), 1)
        self.assertEqual(self.state.get("edited", []), [])

    def test_unlinked_and_coauthor_problems_are_explained(self):
        pr = self.setup_pr(5, ALICE, SHA_A, None, ALICE, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("not linked to a GitHub account", self.notice(5))
        self.state = fresh_state()
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], message="Change\n\nCo-authored-by: Carol <carol@example.com>")
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Co-authored-by: Name <ID+login@users.noreply.github.com>", self.notice(5))

    def test_passing_pr_without_a_notice_gets_no_comment(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.nudges(5), [])

    def test_signing_on_the_pr_records_turns_it_green_and_updates_the_notice(self):
        pr = self.setup_pr(5, ALICE, SHA_A, head_repo=999)
        self.run_bot("pull_request_target", self.pr_event(pr))
        r = self.pr_sign(self.pr_sign_comment(ALICE, 5), 5)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(len(self.records()), 1)
        self.assertIn(f"(https://github.com/{REPO}/pull/5#issuecomment-800).", self.records()[0]["body"])
        self.assertEqual(self.state["reactions"], [{"comment": 800, "content": "+1"}])
        self.assertEqual(self.last_state(SHA_A), "success")
        self.assertIn("has accepted the agreement", self.notice(5))

    def test_coauthor_signing_on_someone_elses_pr_rechecks_that_pr(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.last_state(SHA_A), "failure")
        r = self.pr_sign(self.pr_sign_comment(BOB, 5), 5)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.last_state(SHA_A), "success")
        self.assertIn("has accepted the agreement", self.notice(5))

    def test_partial_signing_updates_who_is_still_missing(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB)
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.pr_sign(self.pr_sign_comment(ALICE, 5), 5)
        self.assertEqual(self.last_state(SHA_A), "failure")
        self.assertIn("Still needed from: `bob`\n", self.notice(5))

    def test_signer_already_recorded_on_a_pr_rechecks_only_that_pr(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB, signed=[ALICE, BOB])
        self.setup_pr(6, ALICE, SHA_B, signed=[])
        r = self.pr_sign(self.pr_sign_comment(BOB, 5), 5)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.records(), [])
        self.assertEqual(self.states(SHA_A), ["success"])
        self.assertEqual(self.states(SHA_B), [])

    def test_ordinary_talk_on_a_pr_is_ignored_but_near_misses_get_a_reaction(self):
        self.setup_pr(5, ALICE, SHA_A)
        r = self.pr_sign(self.pr_sign_comment(ALICE, 5, body="Do I need the Contributor License Agreement? I agree with the idea."), 5)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.records(), [])
        self.assertEqual(self.state.get("reactions", []), [])
        r = self.pr_sign(self.pr_sign_comment(ALICE, 5, cid=801, body=SENTENCE.replace(",", "")), 5)
        self.assertEqual(self.records(), [])
        self.assertEqual(self.state.get("reactions"), [{"comment": 801, "content": "confused"}])

    def test_pr_comment_url_must_match_the_pr(self):
        self.setup_pr(5, ALICE, SHA_A)
        c = self.pr_sign_comment(ALICE, 5)
        c["html_url"] = f"https://github.com/{REPO}/issues/5#issuecomment-800"
        r = self.pr_sign(c, 5, refusal="unexpected comment URL")
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.records(), [])

    def test_comment_claiming_a_pr_that_does_not_exist_records_nothing(self):
        r = self.pr_sign(self.pr_sign_comment(ALICE, 77), 77, refusal="unexpected base repository")
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.records(), [])

    def test_pr_comment_cannot_point_at_another_issue(self):
        self.setup_pr(5, ALICE, SHA_A)
        c = self.pr_sign_comment(ALICE, 5)
        c["issue_url"] = f"https://api.github.com/repos/{REPO}/issues/1"
        r = self.pr_sign(c, 5)
        self.assertEqual(self.records(), [])

    def test_comments_on_issues_cannot_sign(self):
        # Neither an ordinary issue nor the records issue accepts signatures.
        for number in (1, 2):
            with self.subTest(number):
                self.state = fresh_state()
                c = sign_comment(ALICE)
                c["issue_url"] = f"https://api.github.com/repos/{REPO}/issues/{number}"
                c["html_url"] = f"https://github.com/{REPO}/issues/{number}#issuecomment-700"
                self.state["issues"][str(number)].append(c)
                ev = {"action": "created", "issue": {"number": number},
                      "comment": {"id": c["id"], "user": c["user"], "body": c["body"]}}
                r = self.run_bot("issue_comment", ev, refusal="wrong issue")
                self.assertNotEqual(r.returncode, 0)
                self.assertEqual(self.records(), [])
                self.assertEqual(self.state.get("reactions", []), [])

    def test_failed_notice_never_changes_the_decision(self):
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE])
        self.state["fail"] = ["GET /issues/5/comments"]
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertEqual(self.states(SHA_A), ["success"])
        self.state = fresh_state()
        pr = self.setup_pr(5, ALICE, SHA_A)
        self.state["fail"] = ["POST /issues/5/comments"]
        r = self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertNotEqual(r.returncode, 0)
        self.assertEqual(self.states(SHA_A), ["failure"])

    def test_hostile_logins_in_commits_are_not_echoed(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, dict(BOB, login="x](https://evil)"), signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertNotIn("evil", self.notice(5))

    def test_stale_open_event_reads_nothing_else(self):
        self.setup_pr(5, ALICE, SHA_B, signed=[ALICE])
        r = self.run_bot("pull_request_target", {"action": "opened", "pull_request": {"number": 5, "head": {"sha": SHA_A}}})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(self.statuses(), [])
        self.assertFalse(any("/issues/" in c or "?state=open" in c for c in self.state["calls"]), self.state["calls"])

    def test_signed_coauthor_is_not_listed_as_missing(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB, signed=[{"login": "carol", "id": 303}],
                           message="Change\n\nCo-authored-by: Carol <303+carol@users.noreply.github.com>")
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Still needed from: @alice, `bob`\n", self.notice(5))

    def test_notice_names_at_most_ten_and_never_mentions_trailer_logins(self):
        trailers = "\n".join(f"Co-authored-by: X <{900000 + i}+victim{i}@users.noreply.github.com>" for i in range(30))
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], message="Change\n\n" + trailers)
        self.run_bot("pull_request_target", self.pr_event(pr))
        body = self.notice(5)
        self.assertNotIn("victim", body)
        self.assertEqual(body.count("account ID"), 10)
        self.assertIn(", and 20 more", body)

    def test_every_notice_the_bot_wrote_is_kept_current(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        self.run_bot("pull_request_target", self.pr_event(pr))
        dup = dict(self.state["issues"]["5"][0], id=4242)
        self.state["issues"]["5"].append(dup)
        self.state["issues"]["2"].append(record(ALICE))
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        bodies = [c["body"] for c in self.state["issues"]["5"] if c["user"] == BOT]
        self.assertEqual(len(bodies), 2)
        self.assertTrue(all("has accepted the agreement" in b for b in bodies), bodies)

    def test_other_reasons_update_an_existing_notice_but_never_start_one(self):
        pr = self.setup_pr(5, ALICE, SHA_A, head_repo=999)
        pr["head"]["repo"]["owner"]["id"] = BOB["id"]
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Still needed from: @alice", self.notice(5))
        self.state["issues"]["2"].append(record(ALICE))
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        self.assertIn("not passing yet: The pull request branch must be in your own fork.", self.notice(5))
        self.state = fresh_state()
        pr = self.setup_pr(5, ALICE, SHA_A, signed=[ALICE], head_repo=999)
        pr["head"]["repo"]["owner"]["id"] = BOB["id"]
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIsNone(self.notice(5))

    def test_notice_follows_the_status_limit(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.state["issues"]["2"].append(record(ALICE))
        self.state["statuses"] += [{"sha": SHA_A, "state": "failure", "context": "other", "description": "x"}] * 900
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        self.assertNotEqual(self.last_state(SHA_A), "success")
        self.assertIn("too many status updates", self.notice(5))

    def test_first_signing_on_own_pr_updates_its_notice_once(self):
        pr = self.setup_pr(5, ALICE, SHA_A)
        self.run_bot("pull_request_target", self.pr_event(pr))
        before = len(self.state["calls"])
        self.pr_sign(self.pr_sign_comment(ALICE, 5), 5)
        lists = [c for c in self.state["calls"][before:] if c.startswith("GET") and "/issues/5/comments" in c]
        self.assertEqual(len(lists), 1, lists)

    def test_only_the_pr_author_is_mentioned_and_each_person_once(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE, BOB,
                           message="Change\n\nCo-authored-by: Bob <202+bob@users.noreply.github.com>")
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertIn("Still needed from: @alice, `bob`\n", self.notice(5))

    def test_forged_commit_authors_are_never_mentioned(self):
        victims = [{"login": f"victim{i}", "id": 900 + i, "type": "User"} for i in range(5)]
        pr = self.setup_pr(5, ALICE, SHA_A, *victims, ALICE, signed=[ALICE])
        self.run_bot("pull_request_target", self.pr_event(pr))
        self.assertNotIn("@victim", self.notice(5))
        self.assertIn("`victim0`", self.notice(5))

    def test_another_prs_draft_cannot_replace_the_instructions(self):
        pr = self.setup_pr(5, ALICE, SHA_A, ALICE)
        self.run_bot("pull_request_target", self.pr_event(pr))
        draft = pull(6, BOB, SHA_A)
        draft["draft"] = True
        self.state["pulls"].insert(0, draft)
        self.state["commits"]["6"] = commits_by(SHA_A, ALICE)
        self.state["issues"]["2"].append(record(BOB))
        self.run_bot("pull_request_target", self.pr_event(pr, "reopened"))
        self.assertIn(SENTENCE, self.notice(5))
        self.assertIn("Still needed from: @alice", self.notice(5))

    def test_signers_draft_at_an_unsigned_commit_still_gets_instructions(self):
        a = self.setup_pr(5, ALICE, SHA_A, BOB, signed=[ALICE])
        carol = {"login": "carol", "id": 303, "type": "User"}
        d = self.setup_pr(6, carol, SHA_A, BOB, signed=[carol])
        d["draft"] = True
        self.run_bot("pull_request_target", self.pr_event(d))
        self.assertEqual(self.last_state(SHA_A), "failure")
        self.assertIn(SENTENCE, self.notice(6))
        self.assertIn("Still needed from: `bob`", self.notice(6))

    def test_unknown_event_fails(self):
        r = self.run_bot("pull_request", {})
        self.assertNotEqual(r.returncode, 0)


class RealConstants(unittest.TestCase):
    """The reviewed constants of the workflow that the scenarios replace."""

    def test_repository_and_maintainer_identity(self):
        self.assertEqual(constant("REPOSITORY"), REPO)
        self.assertEqual(constant("REPOSITORY_ID"), str(REPO_ID))
        self.assertEqual(constant("ADMIN_LOGIN"), MAINTAINER["login"])
        self.assertEqual(constant("MAINTAINER_LOGIN"), MAINTAINER["login"])
        self.assertEqual(constant("MAINTAINER_ID"), str(MAINTAINER["id"]))
        self.assertEqual(constant("DEFAULT_BRANCH"), "main")
        self.assertEqual(constant("CONTEXT"), "Contributor acceptance policy")

    def test_agreement_hash_version_and_sentence_match_the_agreement(self):
        text = AGREEMENT.read_bytes()
        self.assertEqual(hashlib.sha256(text).hexdigest(), SHA256,
                         "CLA.md changed: update AGREEMENT_SHA256, and AGREEMENT_VERSION if the terms changed")
        version = constant("AGREEMENT_VERSION")
        self.assertIn(f"\nVersion {version}\n", text.decode())
        sentence = SENTENCE.replace("1.0", version)
        self.assertIn(f"\n{sentence}\n", text.decode())
        self.assertIn('readonly ACCEPT_SENTENCE="I have read the PineWASM Contributor License Agreement, '
                      'version ${AGREEMENT_VERSION}, and I agree to it."', real_script_text())

    def test_records_issue_and_pull_request_only_signing(self):
        records = constant("RECORDS_ISSUE")
        self.assertRegex(records, r"^[1-9][0-9]{0,5}$")
        # A real issue number, not a placeholder used while porting.
        self.assertLess(int(records), 900000)
        text = WORKFLOW.read_text()
        # Comments start the job only on pull requests, never on an issue.
        self.assertIn("github.event.comment.user.type == 'User' && github.event.issue.pull_request && contains(", text)
        self.assertNotIn("github.event.issue.number", text)
        self.assertNotIn("SIGN_ISSUE", text)


if __name__ == "__main__":
    unittest.main()
