# Pull Request Pipeline Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every pull request is linted, tested and packaged on Windows and Linux, `main` accepts only green pull requests, and a version tag publishes a complete release.

**Architecture:** Keep one main workflow, `.github/workflows/release.yml`. It already builds both systems for pull requests, so a second `ci.yml` would repeat the same work. Tighten that workflow, add a Windows smoke test for what the virtual drive cannot reach, and put the dependency audit in its own small workflow.

**Tech Stack:** GitHub Actions, Rust stable, Bash, PowerShell 7, Inno Setup 6.

**Spec:** The "PR CI/CD pipeline" guide that the project owner supplied on 2026-12-21. It is not in the repository; the table below records every decision taken from it.

## Decisions on the guide

| Guide | Decision | Reason |
|---|---|---|
| New `ci.yml` with lint, test and build jobs | **Change**: extend `release.yml` | It already runs clippy, tests and packaging on `pull_request`. |
| All jobs on `ubuntu-latest` | **Reject** | Most recent bugs were Windows-only. Linux stays on `ubuntu-22.04`, because the AppImage needs at least the glibc it was built with. |
| `needs: lint` before test and build | **Reject** | Each job starts on a new machine and compiles again. One job per system is cheaper. |
| `clippy --all-features` | **Reject** | `--all-targets` already lints the virtual drive through the dev-dependencies. `--all-features` near a release build risks shipping the `fake-drive` feature. |
| `cargo fmt --check` | **Accept, late** (Task 6) | 266 places differ today. With the settings in Task 6 it is 44. |
| Cache | **Accept**, using `Swatinem/rust-cache` | A plain cache of `target` keeps growing. Tag builds do not use the cache, so a release is always built from scratch. |
| `cargo audit` on every pull request | **Change**: weekly, and when `Cargo.lock` changes; not required | A new advisory must not block an unrelated pull request. |
| Pin actions to commit SHAs | **Accept** | Dependabot keeps the pins current. |
| `pull_request`, never `pull_request_target`; read-only token | **Accept** | Already the case. The pipeline uses no secrets, so pull requests from forks work fully. |
| Pull request comments through `workflow_run` | **Reject** | The status checks show the same information without a write token. |
| Branch protection | **Accept** (Task 7), in the web interface | Terraform is not worth it for one repository. |
| Loop devices as a fake drive | **Reject** | They are not optical drives. The `fake-drive` feature covers this. |
| "No optical-drive emulation" on runners | **Correct for Linux only** | On Windows, `Mount-DiskImage` creates a real CD-ROM drive letter. Task 3 uses it. |

## Global Constraints

- Release programs must never contain the `fake-drive` feature. Both packaging scripts check for the text `DISCMASTER_FAKE_DRIVE`; keep those checks.
- Workflow token: `permissions: contents: read`. Only the `release` job has `contents: write`.
- Required check names are exactly `Windows` and `Linux`. Renaming a job breaks branch protection.
- Every `uses:` line has a full commit SHA followed by the version in a comment.
- `cargo` always runs with `--locked`, except `cargo fmt`.
- Shell scripts keep LF line endings (`.gitattributes` handles this) and are executable in git.

## Review Focus

1. **A missing file in a release.** The upload action only warns when a listed file does not exist. Expected: the release fails. Owner: Task 4.
2. **A tag that does not match the version in `Cargo.toml`.** Expected: the build stops before compiling. Owner: Task 4.
3. **The smoke test run on a developer's PC that has DiscMaster installed.** Expected: it refuses to start, and the installed copy is untouched. Owner: Task 3.
4. **A pull request from a fork.** Expected: the same checks run and pass without secrets. Owner: Task 7.
5. **A second push while the first run is in progress.** Expected: the old pull request run is cancelled, but a running `main` or tag build never is. A `main` build that is still queued may be replaced by a newer one, which is fine. Owner: Task 2.

---

### Task 1: Commit the current work and get it through CI

The Windows work of 2026-12-21 is not committed and has never been built on Linux. Nothing else can be verified before this.

**Files:**
- Commit: everything `git status` lists. `target/` is already ignored.

- [ ] **Step 1: Create a branch**: `git switch -c windows-support rust-rewrite`
- [ ] **Step 2: Stage, and mark the new scripts executable.** Windows does not record this by itself.

```bash
git add -A
git update-index --chmod=+x packaging/fetch_paranoia.sh packaging/build_windows.sh
git ls-files -s packaging/*.sh
```

Expected: every line starts with `100755`.

- [ ] **Step 3: Review** `git diff --cached --stat`. Expected: no file from `target/`, and `core/src/cdda/linux.rs` shown as renamed to `paranoia.rs`.
- [ ] **Step 4: Commit** as `feat: Windows installer, cd-paranoia, virtual drive and VCD repairs`.
- [ ] **Step 5: Push and open a pull request into `rust-rewrite`.** Expected: both `build` checks pass. A Linux failure here is a real finding from code that was only compiled on Windows; fix it on this branch.
- [ ] **Step 6: Install the setup program** from the run's `DiscMaster-windows` artifact on a PC and rip one disc. CI compiles with MSVC, while the local builds so far used the GNU toolchain.
- [ ] **Step 7: Merge, then open a pull request from `rust-rewrite` into `main`** and merge it when green. `main` still holds the Python version, and the later tasks target `main`.

### Task 2: Tighten the main workflow

**Files:**
- Modify: `.github/workflows/release.yml`

**Interfaces:**
- Produces: check names `Windows` and `Linux`, used by Task 7.

- [ ] **Step 1: Replace the triggers and add concurrency.** Today a push to a branch with an open pull request runs everything twice.

```yaml
on:
  push:
    branches: [main]
    tags: ['v*']
  pull_request:
  workflow_dispatch:

concurrency:
  group: ${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: ${{ github.event_name == 'pull_request' }}
```

- [ ] **Step 2: Give the jobs fixed names and a time limit.** Add `name: Linux` and `name: Windows` to the two matrix entries, and to the `build` job add `name: ${{ matrix.name }}` and `timeout-minutes: 40`. The current runs take about 9 and 11 minutes.
- [ ] **Step 3: Pin the actions**, and set `persist-credentials: false` on checkout:

```yaml
actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1            # v7.0.1
actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9     # v7.0.2
actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333   # v8.0.2
softprops/action-gh-release@b8fc24e13ab96efed5a0dd7ec0e96411a26065e3 # v3.1.0
Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0         # v2.9.3
```

These are new major versions of actions the workflow uses today. The pull request run tests the first two; the `v3.0.0-rc.1` tag in Task 4 tests the release pair.

- [ ] **Step 4: Add the cache** directly after "Install Rust". Only `main` saves it; pull requests read it.

```yaml
      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2.9.3
        if: github.ref_type != 'tag'
        with:
          save-if: ${{ github.ref == 'refs/heads/main' }}
```

- [ ] **Step 5: Keep pull request artifacts for 7 days.** On `upload-artifact`, set `retention-days: 7`. Releases keep their own copies.
- [ ] **Step 6: Verify on a pull request.** Expected: exactly two checks, `Windows` and `Linux`, both green. Push a second commit during the run; the first run becomes "Cancelled".
- [ ] **Step 7: After merging, compare times.** Rerun a pull request once `main` has saved its cache, and record both times in the pull request. Baseline: Windows 10:34, Linux 8:55.
- [ ] **Step 8: Commit** as `ci: run once per change, cache builds and pin actions`.

### Task 3: Smoke-test the Windows package on a mounted disc

The virtual drive bypasses `core/src/win.rs`, and nothing in CI runs the installer. This automates the checks that were done by hand on 2026-12-21.

**Files:**
- Create: `tests/fixtures/vcd.iso`
- Create: `packaging/smoke_windows.ps1`
- Modify: `.github/workflows/release.yml` (step "Package Windows installer and zip")

**Interfaces:**
- Consumes: `target/dist/DiscMaster/` and `target/dist/DiscMaster-windows-x64-setup.exe` from `packaging/build_windows.sh`.
- Produces: `packaging/smoke_windows.ps1`, no parameters, exit code 0 only if every check passes.

- [ ] **Step 1: Create the fixture.** One 2-second `ntsc-vcd` clip, wrapped with `fake_drive::windows_dat(&fake_drive::xa_sectors(..))`, stored as `/MPEGAV/AVSEQ01.DAT` in an ISO 9660 + Joliet image with the label `SMOKE_VCD`. Make it with `pycdlib` on a developer's PC; CI only reads the file. Expected: under 1 MB.
- [ ] **Step 2: Write the script** with these checks, in this order. Set `$env:PATH` to `$env:SystemRoot\System32` first, so that only bundled tools can be found.

| # | Check | Passes when |
|---|---|---|
| 1 | DiscMaster is not installed yet: `HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E0B4B0C-6C0F-4B7E-9D0E-6B1D3B1C52A7}_is1` | The key is absent. Otherwise print "DiscMaster is installed on this PC; not touching it" and exit 1. |
| 2 | Mount the ISO with `Mount-DiskImage`, then run `discmaster.exe --json drives` | A drive has the label `SMOKE_VCD` |
| 3 | `discmaster.exe rip <letter>: -o <temp folder named शादी>` | Exit code 0 and `VCD_Track_01.mp4` exists |
| 4 | Install with `/VERYSILENT /SUPPRESSMSGBOXES "/DIR=<temp>"` | Exit code 0, every file from `target/dist/DiscMaster` is present, `install.log` contains `Installation process succeeded` |
| 5 | Run the installed `discmaster.exe --version` | Exit code 0 |
| 6 | Run `unins000.exe /VERYSILENT` and wait up to 15 s | The folder and the Start menu shortcut are gone |

Unmount the ISO and delete the temporary folders in a `finally` block.

- [ ] **Step 3: Prove that it can fail.** In a temporary edit, delete the installed `cd-paranoia.exe` right after setup finishes and before check 4 compares the files. Expected: exit code 1 and a message that names the file. Undo the edit.
- [ ] **Step 4: Prove check 1.** Install DiscMaster normally and run the script. Expected: exit code 1, and the installed copy still opens.
- [ ] **Step 5: Call it from the workflow** after `packaging/build_windows.sh target/ffmpeg`: `pwsh -File packaging/smoke_windows.ps1`. Expected: the `Windows` check is green.
- [ ] **Step 6: Commit** as `test: smoke-test the Windows package on a mounted disc`.

### Task 4: Make releases safe

The Python releases are `v2.0.1` and `v2.0.2`, but the Rust workspace says `0.2.0`. Released as it is, the rewrite would look older than what it replaces. This plan uses **3.0.0**.

**Files:**
- Modify: `Cargo.toml` (`[workspace.package] version`), `Cargo.lock`
- Modify: `.github/workflows/release.yml`

- [ ] **Step 1: Set the version to `3.0.0`** and run `cargo check --workspace` once, without `--locked`, to update `Cargo.lock`. Expected: `git diff Cargo.lock` changes only the three `discmaster*` entries.
- [ ] **Step 2: Check the tag** in the `build` job, directly after "Install Rust". A test release such as `v3.0.0-rc.1` belongs to version `3.0.0`.

```yaml
      - name: Check that the tag matches Cargo.toml
        if: github.ref_type == 'tag'
        run: |
          version=$(cargo pkgid -p discmaster | sed 's/.*[#@]//')
          [ "${GITHUB_REF_NAME%%-*}" = "v$version" ] || { echo "::error::Tag $GITHUB_REF_NAME does not match version $version"; exit 1; }
```

- [ ] **Step 3: Harden the release step.** On `action-gh-release`, add `fail_on_unmatched_files: true` and `prerelease: ${{ contains(github.ref_name, '-') }}`.
- [ ] **Step 4: Commit** as `ci: check release tags and files, set version 3.0.0`, and merge.
- [ ] **Step 5: Push the tag `v9.9.9-rc.1`.** Expected: both builds stop at the tag check and no release appears. Delete the tag.
- [ ] **Step 6: Push the tag `v3.0.0-rc.1`.** Expected: a pre-release with exactly `DiscMaster-x86_64.AppImage`, `DiscMaster-windows-x64.zip` and `DiscMaster-windows-x64-setup.exe`, while `v2.0.2` is still marked "Latest".

### Task 5: Watch dependencies

Checked on 2026-12-21 against osv.dev: 452 external crates and no known vulnerability. Four crates are marked unmaintained: `ttf-parser`, `zbus_names`, `zvariant` and `zvariant_derive`. The project does not depend on any of them directly, and no fixed version is listed. `cargo audit` reports these as warnings and still passes; do not add `--deny warnings`.

**Files:**
- Create: `.github/workflows/audit.yml`
- Create: `.github/dependabot.yml`

- [ ] **Step 1: Create the audit workflow.** Triggers: `schedule` with cron `17 4 * * 1`, `workflow_dispatch`, and `pull_request` with `paths: [Cargo.lock]`. Token: `contents: read`. One job on `ubuntu-latest`: the pinned checkout, then `taiki-e/install-action@8ec25d6ca4de8cb6c8261af8377a9b9bab4fa112 # v2.91.5` with `tool: cargo-audit`, then `cargo audit`.
- [ ] **Step 2: Create the Dependabot file.** Two entries for directory `/`: `github-actions`, weekly; `cargo`, monthly, with all minor and patch updates in one group.
- [ ] **Step 3: Verify.** Start the audit by hand from the Actions tab. Expected: green, with unmaintained warnings only.
- [ ] **Step 4: Commit** as `ci: audit dependencies weekly`.

### Task 6: Enforce formatting

This rewrites many lines. Do it when no other branch is open.

**Files:**
- Create: `rustfmt.toml`, `.git-blame-ignore-revs`
- Modify: all `.rs` files (formatting only), `.github/workflows/release.yml`

- [ ] **Step 1: Create `rustfmt.toml`** with `max_width = 130` and `use_small_heuristics = "Max"`. This is closest to the existing style: 44 places change, against 266 with the defaults.
- [ ] **Step 2: Run `cargo fmt --all`**, then `cargo test --workspace --locked`. Expected: the same number of tests pass as before.
- [ ] **Step 3: Commit only this** as `style: format with rustfmt`. Put that commit's full hash in `.git-blame-ignore-revs`. Merge without squashing, because squashing changes the hash.
- [ ] **Step 4: Add the check.** Add `--component rustfmt` to the toolchain step, and `- run: cargo fmt --all -- --check` before clippy, with `if: runner.os == 'Linux'`. Formatting is the same on both systems.
- [ ] **Step 5: Verify.** Push a badly indented line to a test pull request. Expected: `Linux` fails at the format step. Commit as `ci: check formatting`.

### Task 7: Protect `main`

**Files:**
- Create: `CONTRIBUTING.md`

- [ ] **Step 1: Write `CONTRIBUTING.md`**, at most 40 lines: the two required checks; the three local commands (`cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`); how to test without a drive (link to the README section); and that changes to disc reading should state which real drive and disc they were tested with. Commit as `docs: explain how to contribute`.
- [ ] **Step 2: Add a ruleset** under Settings, Rules, Rulesets, for the default branch: require a pull request with **0** approvals (a single maintainer cannot approve their own), require the status checks `Windows` and `Linux`, block force pushes, and restrict deletions. Leave "Require branches to be up to date" off; it forces an extra 10-minute run after every merge.
- [ ] **Step 3: Under Settings, Actions, General**, require approval for workflows from all external contributors, and set the default workflow permissions to read-only.
- [ ] **Step 4: Prove the gate.** Open a pull request with `assert!(false)` in a core test. Expected: both checks fail and merging is blocked. Close it.
- [ ] **Step 5: Prove the fork path.** Open a pull request from a fork under a second account. Expected: it waits for approval, then both checks pass.

## Not included

- **Code signing.** Windows SmartScreen will warn about the installer until it is signed. That needs a paid certificate or a signing service, and a secret, so it deserves its own plan.
- **A real drive in CI.** Hosted runners have none, and a self-hosted runner must not run code from strangers. Before each release, rip one Audio CD, one Video CD and one DVD by hand.
- **Fixed FFmpeg versions.** `fetch_ffmpeg.sh` verifies the checksum but downloads the newest 8.1 build, so two builds can contain different FFmpeg revisions. The exact revision is recorded in `THIRD_PARTY/ffmpeg-build.txt`.
