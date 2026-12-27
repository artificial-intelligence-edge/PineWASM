# Continuous integration

This page describes hosted validation and the local change planner.
[CONTRIBUTING.md](../CONTRIBUTING.md) lists development checks;
[Releasing](releasing.md) defines the additional release requirements.

## Hosted runs

CI runs full validation whenever a push updates `main`, including every merged
pull request. There are no scheduled runs. Maintainers can also dispatch it
manually on `main`; select `full` for a complete rerun. A release requires a
successful full run on its exact commit. Explicit full reruns execute the
validation commands again instead of reusing results from earlier runs.

A pull request into `main` from a branch of this repository also gets full
validation before it merges: every job that a push to `main` runs, on the
pull request's merge commit. It starts when the pull request is opened,
reopened, marked ready for review, or receives a new push; a new push cancels
that pull request's run in progress. Pull requests from forks do not run
validation. Their `CI result` job fails without checking out their code; see
[Pull requests](#pull-requests).

Every job uses a reviewed GitHub-hosted runner image. The workflows check the
repository name and immutable numeric ID, independently
of repository visibility. Forks and copies cannot report their validation as
PineWASM's own. Setting `ENABLE_WINDOWS_CI` to `true` fails planning because
there is no approved Windows job. See [platform support](platform-support.md)
for the host, target, and feature matrix.

Tests behind a crate feature, such as the `aeneas` extraction roots and the
tests that compare them with the shipped code, run only in the `all-features`
stage. Only the linux-x64 leg of the `rust` job runs that stage; the
macos-arm64 leg runs the default-feature tests, and the `msrv` job only
compiles the all-feature targets. When `ci-reuse` accepts an earlier result
for the same inputs, the job skips this stage with its other steps.

The final `CI result` check rejects failed, cancelled, missing, or unexpectedly
skipped selected jobs. Rust tests and package builds wait for the required
policy checks; the secret and policy checks also cover commits added since the base.
Package validation tests the freshly generated JavaScript/Wasm adapter under
Node.js before retaining the package. Successful local checks and cached
build outputs do not replace this hosted result.

An active run on `main` finishes even when newer commits arrive. GitHub retains
only the newest pending run. This preserves a validated ancestor without
claiming that an earlier success validates a later commit.

## Pull requests

The `pull_request` trigger runs the workflow with a read-only token and no
repository secrets; the workflow never uses `pull_request_target`. Every job
requires the pull request's head repository to be this repository, by its
immutable numeric ID and by name, and its base branch to be `main`. The plan
job checks those identities again before any repository code runs. A pull
request from a fork therefore starts no validation job. Because GitHub reports
a skipped required check as passing, `CI result` still runs for such a pull
request and fails in its first step, before checkout.

A pull-request run checks the commits from the merge base with `main` to the
pull request's head, and the version step against what the merge would land:

- `check-secrets --git-range BASE HEAD` and
  `check-public-boundary --git-range BASE HEAD`, as on `main`;
- `check-compiler-version --git-range MAIN MERGE`, from `main`'s head when the
  run started to the tested merge commit: what the pull request's squash
  commit would land must move the version exactly one SemVer step when it
  changes compiler inputs. A step that `main` has already taken since the
  branch diverged fails here, so merge `main` and bump again;
- `check-dco BASE HEAD`, reported as a warning only. The human author's
  `Signed-off-by` is added when the pull request is squash-merged, so its
  branch commits are usually unsigned. The run on `main` after the merge
  enforces the sign-off as described below.

Build caches are only restored, never saved, so a pull-request run cannot
change a cache that `main` reads. GitHub also scopes caches by branch: a pull
request can read caches from `main`, but `main` never reads a pull request's
caches. The Wasm package from a pull-request run is kept as a workflow artifact
for 14 days and is never published; the npm publishing workflow accepts only
successful push or dispatch runs on `main`. After it publishes a new version,
that workflow creates the matching GitHub release `v<version>`, tagged at the
CI run's commit, with the same verified archive, `SHA256SUMS` and
`provenance.txt` attached. If a later step fails after npm accepted the
upload, rerunning that workflow run skips the upload and still creates the
release, provided npm's files match the run's verified archive.

`CI result` rejects failed, cancelled, missing, or unexpectedly skipped
selected jobs on pull requests as it does on `main`. A maintainer should make
`CI result` a required status check for `main` in branch protection or a
ruleset, so a pull request cannot merge until its run passes.

## Commit-range checks

Each main run checks every commit merged since the last eligible run that
passed. The plan job's `ci-range-base` step finds the base: the head of
the newest successful `CI` run on `main` whose head is
an ancestor of the commit under test and whose workflow found its own base this
way. Until the first such run passes, the base is the unique root commit of
the repository; reviewers check the full tree when it is first pushed. The immutable repository ID is pinned alongside the workflow
identity, and a history with more than one root commit is rejected. If the Actions API cannot
list the runs, planning fails rather than trusting an empty range. From that
base to the run's commit, the run checks:

- every commit for a `Signed-off-by` that matches its author
  (`check-dco BASE HEAD`). Pure merges stay exempt, and Dependabot commits keep
  the exemption they had when a push to `main` checked them;
- every commit for secrets with gitleaks
  (`check-secrets --git-range BASE HEAD`);
- every commit's tree against the repository's path allow and deny rules
  (`check-public-boundary --git-range BASE HEAD`);
- each first-parent step on `main` on its own, which is one merged pull
  request: its squash commit, or its merge commit with everything the merge
  brings in (`check-compiler-version --first-parent BASE HEAD`). Each merged
  pull request that changes compiler inputs must move the version exactly one
  SemVer step, even if several merges arrive before a successful run.

A failed run leaves the base where it was, so the next run checks the same
commits again: a commit on `main` that fails a range check fails every later
run too. Resolve failed checks before promotion; do not skip a failing commit
or replace the baseline merely to make validation pass. A dispatch on a commit
that already passed has no new commits and says so.

To repeat a run's range checks locally, take the base from its plan job's
`Range base` line and run the four commands with that base and the run's
commit. Run the same checks on your branch before opening a pull request;
[CONTRIBUTING.md](../CONTRIBUTING.md) lists them.

## Contribution and workflow protection

Outside pull requests must pass the separate `Contributor acceptance policy`
check, which requires everyone who wrote the commits to accept the
[contributor agreement](../CONTRIBUTING.md#outside-contributions). A ruleset on
`main` requires that status from GitHub Actions, so a status posted with a
personal or other app token does not satisfy it, and workflows from forks need
approval before they run. The contributor-policy workflow runs
on `pull_request_target` and `issue_comment` from `main`; it never checks out,
builds or runs pull request code, and uses no third-party action or secret.
Before merging a pull request from a fork, the maintainer runs the range
checks from [CONTRIBUTING.md](../CONTRIBUTING.md) on its commits and confirms
that the squash commit's author matches a `Signed-off-by` line, because the
run on `main` after the merge enforces the sign-off.
A passing acceptance check is not a full CI run, and a pull request from a fork
does not start validation. Preserve the same-repository
and identity guards when changing workflows; repository renames or transfers
require coordinated changes to the workflow, result record and range checks, and
policy tests. Runner routes must match the static allowlist, and no repository
variable or input may choose a runner.

## Local planning

To inspect a plan against a committed base, replace `BASE` with its commit ID:

```sh
cargo run --locked -p pinewasm_xtask -- ci-plan --base BASE --output plan.json
CI_PLAN="$(cat plan.json)" cargo run --locked -p pinewasm_xtask -- ci-run --stage default
cargo test --locked -p pinewasm_xtask ci::
```

The candidate must match the checkout. The planner uses Cargo dependency
metadata and `.github/ci/components.toml` to find affected packages, reverse
consumers, narrative documents, and non-Cargo fixture dependencies. Unknown
inputs, changed toolchains or workflows, and missing or untrusted baseline
evidence require broader validation. Full plans disable success reuse.

An eligible baseline is a successful tested tree verified against immutable
Git data and the run's own identity. A same-repository pull-request run
can qualify after a squash merge only if its exact tested tree appears in the
candidate's history. A similar tree, a missing result record, or a failed run cannot
qualify. Pushes to `main` and pull requests always run full validation, so
this matters only for a non-full manual dispatch.

Isolated integration-test changes select whole test executables, including
default and all-feature variants; no individual test-name filtering is used.
Shared or deleted inputs select the owning suite. All-feature checks include
the dependency closure. Runtime reproduction selects the affected variants;
shared or uncertain runtime changes rebuild all four. Fixture inputs
and their consumers must be registered explicitly in `components.toml`.

Build caches only accelerate compilation. Each checkout owns its extracted
cache; incomplete restores cannot count as successful checks. Selected jobs
currently execute their checks rather than reusing earlier success. Job
summaries record the selected tasks and reasons; the workflow defines the
current timeouts and cache configuration.
