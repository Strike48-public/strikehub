# Releasing StrikeHub

A release that can use the Apple signing key happens only as a deliberate
manual action by a named person. Nothing automated can start one.

## Cutting a release

1. Bump `version` in `Cargo.toml` in the PR that ships the change (the release
   re-stamps it from the input anyway, so artifacts always carry the release
   version).
2. Actions, Release, Run workflow, on `main`:
   - `version`: the version without the `v`, for example `0.1.23`. The release
     creates the `v0.1.23` tag itself, on the commit it built.
   - `dry_run`: build only, publish nothing (no image push, no GitHub
     Release). Default on.
   - `macos_signing`: sign and notarize the macOS binaries and DMGs.
3. If `macos_signing` is on, the macOS jobs wait for an approval: a required
   reviewer opens the run, clicks "Review deployments", selects
   `apple-signing` and approves. With "prevent self-review" on (recommended),
   the person who started the run cannot approve it, so a signed release
   takes two people.

Pushing a `v*` tag no longer cuts a release.

## Who can release

1. **Manual start only.** `.github/workflows/release.yml` has a single
   trigger, `workflow_dispatch`.
2. **Named people.** The first job, `release-gate`, fails unless the person
   who started the run (`github.actor`) and the person who started this
   attempt (`github.triggering_actor`, which differs on a re-run) are both
   listed in [`.github/release-approvers`](../.github/release-approvers),
   read from `main`. The signing jobs repeat that check, because re-running a
   failed job alone skips `release-gate`.
3. **Approval click.** The Apple credentials are secrets of the
   `apple-signing` GitHub Environment, not repository or organization
   secrets. Only the macOS jobs of a signed run name that environment, so a
   signed run pauses until one of its required reviewers (the same people)
   approves it. The environment accepts only `main`, and administrators
   cannot bypass it.
4. **Fail closed.** Before any build starts, `release-gate` (read-only, no
   secrets) checks through the API that `apple-signing` exists and has required reviewers (all on the
   list), no admin bypass and a `main`-only deployment policy. GitHub would
   otherwise create a missing environment, unprotected, the first time a job
   named it, so merging this before the environment exists blocks releases
   instead. The next job, `apple-secret-scope`, fails if any Apple secret
   name is readable outside the environment: it has no environment, so a
   non-empty value there means a repository or organization secret of that
   name exists and every workflow could read it. Each failure is a named
   error (`E_NOT_DISPATCH`, `E_ACTOR_NOT_LISTED`, `E_SIGNING_REF`,
   `E_BAD_VERSION`, `E_ENV_MISSING`, `E_ENV_UNREADABLE`,
   `E_ENV_UNPROTECTED`, `E_AMBIENT_SECRET`, ...), following the release-to-zot
   v2 gate in Strike48/iac-software-delivery.
5. **One at a time.** `concurrency: release` queues a second release behind
   one that is running or waiting for approval.

The gate also writes the version, commit, signing flag and who started the
run to the run summary, which is what the reviewer approves. Forks never run
the release: every job keeps `if: github.repository_owner ==
'Strike48-public'`.

`scripts/release/release-gate.test.sh` (CI job "Release gate self-test") pins
the gate's checks and the workflow's shape.

## Where the key lives

Secrets of the `apple-signing` environment (Settings, Environments):

| Secret | Value |
|--------|-------|
| `APPLE_CERTIFICATE_P12` | base64 of the Developer ID Application `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | the `.p12` export password |
| `APPLE_TEAM_ID` | the 10-character Team ID |
| `APPLE_ID` | the Apple ID used for notarization |
| `APPLE_APP_PASSWORD` | its app-specific password |

None of these may exist as a repository or organization secret visible to
this repository; the release gate fails if one does.

## Setting up or changing the approvers

A repository admin runs, from a clone of `main`:

```bash
scripts/release/setup-apple-signing-environment.sh           # dry run: prints the payload, changes nothing
scripts/release/setup-apple-signing-environment.sh --apply   # writes it (prevent self-review on by default)
```

With `--apply` it creates or updates `apple-signing` (required reviewers from
`.github/release-approvers`, self-review prevented unless
`--allow-self-review`, no admin bypass, `main` only), verifies it with the
gate's own check, and prints the `gh secret set --env apple-signing ...` and
`gh secret delete ...` commands still needed.

To add or remove a person: change `.github/release-approvers` in a pull
request (CODEOWNERS routes it to the current approvers), merge it, then
re-run the setup script so the environment's reviewers match. Until both
agree, `release-gate` fails.

## What this does not cover

Repository and organization admins can still change the environment, its
secrets, the rulesets and (through a reviewed pull request) the workflows;
that is governed by the `main` ruleset and CODEOWNERS, not by this workflow.
Once a reviewer approves a run, its macOS jobs run the code of the dispatched
commit on `main`, so the approval is the point to check what is being
released.
