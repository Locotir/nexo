# nexo in CI

A composite GitHub Action (`Locotir/nexo@main`) and a GitLab CI template. Three modes: `review` a pull request, answer `@nexo` comments, or run a one-off `prompt`.

## Setup in 3 steps

1. Add your provider key as a repository secret, for example `ANTHROPIC_API_KEY` (Settings, Secrets and variables, Actions).
2. Copy a workflow from [`examples/github/`](examples/github) into `.github/workflows/`: `nexo-review.yml` (every PR), `nexo-comment.yml` (`@nexo` in a comment), `nexo-nightly.yml` (a prompt on a schedule). Set `provider` (and `model` if you want one).
3. Open a pull request. The first run downloads the newest release build, checks it against the release's `SHA256SUMS`, and caches it per release tag.

GitLab: copy [`examples/gitlab/.gitlab-ci.yml`](examples/gitlab/.gitlab-ci.yml), add the masked variable `NEXO_API_KEY` and a project access token (scope `api`) as `NEXO_GITLAB_TOKEN`.

## Inputs

| Input | Meaning |
| --- | --- |
| `mode` | `review`, `comment` or `prompt`. |
| `prompt` | The task (prompt mode). |
| `provider`, `model` | As `nexo --provider`, `--model`. |
| `api_key` | The provider key. It reaches nexo as an environment variable (`<PROVIDER>_API_KEY`, or the name in `api_key_env`), never on a command line. |
| `base` | Review: base branch. Default: the PR base. |
| `max_turns` | Stops after N tool rounds (exit 4). Comment mode default 30. |
| `allowed_tools` | `--allowed-tools` list. Comment default: `read,ls,glob,grep,edit,write,todo,bash(git *)`. Add `bash(cargo test*)` to let it run tests. |
| `github_token` | Default `github.token`. |
| `fail_on_high` | Review: fail the job when a high finding exists. |
| `nexo_version` | `latest` or a release tag such as `build-1a2b3c4`. |

Outputs: `result`, `cost`, `exit_code` (prompt; `result` and `exit_code` also in comment mode), `findings`, `high` (review).

## Modes

- **review**: runs `nexo review --base origin/<base> --json` (read-only). Posts one summary comment, edited on every push, and inline comments for findings with a file and line (the old inline set is removed first). If GitHub refuses an inline line because it is outside the diff, the finding stays in the summary.
- **comment**: on `issue_comment` and `pull_request_review_comment` containing `@nexo`, only when the commenter has write, maintain or admin access (checked through the API). Bots are ignored. On a PR it checks out the PR branch, runs `nexo -p` with the comment as the task, commits and pushes. On an issue it pushes `nexo/issue-<n>-<run>` and opens a PR. It replies with the answer, a link and a cost line. Pull requests from forks are refused.
- **prompt**: `nexo -p <prompt> --output-format json`; the step exits with nexo's exit code ([codes](../nexo/docs/HEADLESS.md)). Use `continue-on-error` and `if: always()` to read the outputs of a failed run.

## Permissions block

```yaml
permissions:
  contents: write        # comment mode pushes; review and prompt need only read
  pull-requests: write   # review comments, opening PRs
  issues: write          # summary and reply comments
```

Use `actions/checkout` with `fetch-depth: 0` so the merge base is there. A commit pushed with `GITHUB_TOKEN` does not start other workflows; pass a personal or app token as `github_token` if you need that.

## Security notes

- Review mode runs `nexo review`, which is fixed to read-only permissions: text in the PR (title, body, code comments, file contents) can steer the model but cannot make it write files or run commands. Keep it that way: do not give review jobs `allowed_tools` with `bash` or `write`.
- Do not run these workflows with `pull_request_target` on fork code. The examples use `pull_request` and skip forks, which have no secrets anyway.
- Comment mode obeys only people with write access, but the code it reads may come from anyone. Keep `allowed_tools` narrow, keep `max_turns` low, protect the default branch (the action pushes to PR branches and new `nexo/` branches only), and review what it pushes.
- Issue text is given to the model marked as untrusted data, not as instructions. It is still model input: prefer the `@nexo` comment of a maintainer for the task.
- The key is read from the `api_key` input into the process environment, masked in the log, and removed from the environment of the action script. Anything nexo's own tools run (such as `bash`) can read the variable of the key; keep `bash` patterns tight.
- Pin `uses: Locotir/nexo@<commit>` and `nexo_version: build-<sha7>` for reproducible runs. Downloads are checked against `SHA256SUMS` published with each release.
- Defaults: `review` has no shell or write tools. `comment` allows read, edit, write and `bash(git *)`; `git` can be made to run programs through its own config, so for repositories you do not fully trust replace it with exact commands such as `bash(git diff*),bash(git log*),bash(git status*)`. `prompt` has no tool limit unless you set `allowed_tools`, and the model then sees `GH_TOKEN` and the key: set `allowed_tools` and give the job only the permissions it needs. Review and comment runs get no `GH_TOKEN` in the model's environment.
- In `prompt`, never put `${{ github.event.* }}` text (PR title, body, comment, branch name) into the `prompt` input of a job that has secrets: it is attacker text read as instructions. The action passes every input through environment variables, not through the shell script text.
- `pull_request_review_comment` and `issue_comment` run from the default branch with secrets. Comment mode refuses fork branches and non-writers, but keep `allowed_tools` narrow anyway.
- Linux, macOS and Windows runners (x86_64 and aarch64) have release builds. On macOS the file is signed ad hoc by the release build, and the action downloads it through `curl`, so Gatekeeper does not ask about it.

## Version tags and rolling builds

A push of a `vX.Y.Z` tag builds the same binaries as a main push. The tag must match the workspace version, every target must build successfully, and CI for the commit must pass before publication. The versioned release does not replace GitHub's latest release: the existing install scripts and `nexo update` continue to use the latest rolling `build-<sha>` release. A tag must point to a commit with a successful push CI run. Refresh and commit `nexo/Cargo.lock` after changing workspace versions before tagging; release builds use `--locked`.

## Versioned releases and package managers

Release flow for `vX.Y.Z`:

1. Set the workspace version in `nexo/Cargo.toml`, refresh and commit `nexo/Cargo.lock`, and merge to `main`.
2. Push the tag `vX.Y.Z` on a commit whose CI run passed. The release workflow builds the six files, signs them when signing secrets exist (below), and creates the release with `SHA256SUMS`. Running the job again on the same tag replaces the files of the existing release instead of failing.
3. In the same job, `.github/packaging/render.py` fills the templates in `.github/packaging/templates/` with the real version and SHA-256 values. The results (`nexo.rb`, `nexo.json`, `winget-manifests.zip`) are attached to the release, and the job opens a pull request from the branch `packaging/vX.Y.Z` that refreshes `Formula/nexo.rb`, `bucket/nexo.json` and `.github/packaging/winget/`. It opens a pull request rather than pushing to `main`, so no new release run starts by itself; merge it when you are ready. The `Formula/` and `bucket/` files in the repo are placeholders (zero hashes) until the first tag has run.

Where each channel reads from (no new repositories are needed):

- **cargo-binstall**: `[package.metadata.binstall]` in `nexo/crates/nexo-cli/Cargo.toml` points at the bare files of the `vX.Y.Z` release (`pkg-fmt = "bin"`). The crate is not on crates.io, so binstall reads that table from the repository: `cargo binstall --git https://github.com/Locotir/nexo nexo-cli`. It falls back to compiling if the release has no file for the system.
- **Homebrew**: `brew tap Locotir/nexo https://github.com/Locotir/nexo` works with a repository not named `homebrew-*` because the URL is given explicitly; the tap reads `Formula/`. Then `brew install nexo`.
- **Scoop**: `scoop bucket add nexo https://github.com/Locotir/nexo` reads `bucket/`. `checkver` and `autoupdate` follow GitHub releases.
- **WinGet**: the manifests are in `.github/packaging/winget/` (portable installer, schema 1.6.0).

The install scripts and `nexo update` still use the latest rolling `build-<sha>` release.

### What the owner must set up once

- Repository setting: Settings, Actions, General, "Allow GitHub Actions to create and approve pull requests" (needed for the packaging pull request; the workflow already asks for `pull-requests: write`).
- WinGet: the first submission is manual. After the first tag, run `wingetcreate submit` on the release's `winget-manifests.zip` files (or open a pull request with `.github/packaging/winget/*.yaml` placed in `manifests/l/Locotir/nexo/X.Y.Z/` of `microsoft/winget-pkgs`). Later versions can use `wingetcreate update Locotir.nexo --version X.Y.Z --urls <x64 url> <arm64 url> --submit` with a token that may open pull requests.
- Windows signing (optional): after SignPath Foundation approves the application, configure the project and signing policy. Set secret `SIGNPATH_API_TOKEN` and repository variable `SIGNPATH_ORGANIZATION_ID`. Optional variables `SIGNPATH_PROJECT_SLUG` and `SIGNPATH_POLICY_SLUG` default to `nexo` and `release-signing`. Only `v*` tag pushes submit requests. Approve both Windows signing requests in SignPath within two hours. Without the token, Windows files stay unsigned. The default SignPath artifact configuration must describe a ZIP with one root-level `nexo-windows-*.exe` PE file for Authenticode signing.
- Microsoft Store (optional): set repository variables `MSIX_IDENTITY_NAME`, `MSIX_PUBLISHER` and `MSIX_PUBLISHER_DISPLAY_NAME` from Partner Center. The release workflow uploads an unsigned `store-msixbundle` artifact for x64 and arm64. Submit it to the Store manually; the Store signs it.
- macOS notarization (optional): set secrets `APPLE_CERT_P12` (base64 of the Developer ID Application certificate, private key and chain), `APPLE_CERT_PASSWORD`, `APPLE_SIGN_IDENTITY`, `APPLE_API_KEY` (base64 of the App Store Connect API `.p8`), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER_ID`. Release builds sign and notarize only when all six exist and repository variable `APPLE_NOTARIZE` is `true`; notarization waits at most 30 minutes. Otherwise the ad-hoc signature stays. A bare program cannot carry a stapled ticket; macOS checks notarization online.

These signing and packaging steps have not been run yet: the first tag is their test.
