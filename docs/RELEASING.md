# Releasing blip

This document explains how `blip` turns a git tag into downloadable binaries
and a PyPI package. It assumes no prior GitHub Actions or release experience.

## The mental model

| Concept | What it is | Where it lives |
| :--- | :--- | :--- |
| **Commit** | A snapshot of the source code | Git history |
| **Tag** | A named pointer to a commit, e.g. `v0.1.0` | Git refs |
| **Release** | A GitHub page attached to a tag | GitHub Releases |
| **Release asset** | A file attached to a release, e.g. `blip-linux-x86_64` | GitHub Releases |
| **Actions artifact** | A temporary build output | Actions run (expires) |

Binaries are **not committed to the repository**. The repository contains the
source, the build scripts, and the workflow. When you push a tag, GitHub Actions
builds the binaries and attaches them to the release.

Example URLs:

```text
https://github.com/picogeeks/blip/releases/tag/v0.1.0
https://github.com/picogeeks/blip/releases/download/v0.1.0/blip-linux-x86_64
https://github.com/picogeeks/blip/releases/latest/download/blip-linux-x86_64
https://github.com/picogeeks/blip/releases/latest/download/install.sh
```

Asset names are deliberately stable (they do not contain the version). That
lets the install script use `releases/latest/download/<asset>` without calling
the GitHub API.

## What gets published

| Asset | Platform | Notes |
| :--- | :--- | :--- |
| `blip-macos-arm64` | macOS Apple Silicon | Ad-hoc signed |
| `blip-macos-x86_64` | macOS Intel | Ad-hoc signed |
| `blip-linux-aarch64` | Linux ARM64 | glibc 2.17+ |
| `blip-linux-x86_64` | Linux x86_64 | glibc 2.17+ |
| `SHA256SUMS` | All | Checksums for the binaries |
| `install.sh` | All | One-line installer |

The Linux binaries are built with
[python-build-standalone](https://github.com/astral-sh/python-build-standalone)
so they keep a glibc 2.17 floor. That covers RHEL 8/9, Amazon Linux 2/2023,
Ubuntu 20.04+, Debian 11+, and other glibc-based distributions.

The native binaries do **not** require Python to be installed. PyInstaller
bundles a Python runtime. The application itself still uses only the standard
library.

Stable tags also publish the pure-Python package to
[PyPI](https://pypi.org/project/blip-speedtest/) as `blip-speedtest`. The
console command is `blip`, and the package requires Python 3.10+.

## One-time repository setup

1. Push the repository to GitHub.
2. Open **Settings → Actions → General** and make sure workflows are enabled.
3. **The repository must be public.** Release assets and `install.sh` are
   downloaded without authentication, and `verify-release` uses plain `curl`.
   A private repository makes those downloads return 404 and breaks the
   one-line installer.
4. The Linux ARM64 runner (`ubuntu-22.04-arm`) is available for public
   repositories. On a private repository, replace that matrix entry with a
   self-hosted or paid ARM runner.
5. Configure PyPI Trusted Publishing. No API token or repository secret is
   stored.
   - Sign in to [PyPI](https://pypi.org) and open
     <https://pypi.org/manage/account/publishing/> (or the project's
     **Settings → Publishing**).
   - Add a pending publisher for `blip-speedtest` with these exact values:
     - **Owner:** `picogeeks`
     - **Repository name:** `blip`
     - **Workflow name:** `release.yml`
     - **Environment name:** `pypi`
   - In GitHub, open **Settings → Environments** and create `pypi` if it does
     not exist. Required reviewers are optional; if set, the PyPI job waits for
     approval.
   - The same settings can be repeated on
     [TestPyPI](https://test.pypi.org/manage/account/publishing/) if you want
     to rehearse uploads separately.
6. No secrets are needed. GitHub Releases use the built-in `GITHUB_TOKEN`;
   PyPI uses OIDC via the `pypi` environment.
7. Optional: protect the `main` branch and require the `CI` workflow to pass.

## Release checklist

1. Make sure `CI` is green on `main` and the installer logo is in sync
   (`python scripts/sync_install_logo.py --check`).
2. Bump `VERSION` in `blip.py` (for example `0.1.0` → `0.2.0`).
3. Commit the version bump:

   ```bash
   git add blip.py
   git commit -m "Release v0.2.0"
   git push origin main
   ```

4. Create and push an annotated tag:

   ```bash
   git tag -a v0.2.0 -m "blip v0.2.0"
   git push origin v0.2.0
   ```

5. Watch the **Release** workflow under the **Actions** tab. Stable tags also
   run `publish-pypi`.
6. Open the release page and verify the assets.
7. Test the installer on at least one macOS and one Linux machine:

   ```bash
   curl -fsSL https://github.com/picogeeks/blip/releases/latest/download/install.sh | bash
   blip --version
   ```

8. Verify the PyPI package:

   ```bash
   pipx install --force blip-speedtest
   blip --version
   ```

9. Confirm the in-app update checker sees the new version. The release must **not** be a
   draft, and a prerelease tag keeps `releases/latest` pointing at the previous
   stable version:

   ```bash
   curl -sS -o /dev/null -D - https://github.com/picogeeks/blip/releases/latest | grep -i '^location:'
   # expect: location: https://github.com/picogeeks/blip/releases/tag/vX.Y.Z
   blip --check-update
   ```

10. If the PyPI job failed after the GitHub release succeeded, fix the cause and
    use **Re-run failed jobs**. Never push the same version twice; PyPI versions
    are immutable.

The tag must match `blip.VERSION`. For a prerelease tag such as
`v0.1.0-rc1`, the workflow strips the `-rc1` suffix before comparing, so
`VERSION = "0.1.0"` is correct.

Prerelease tags skip `publish-pypi`. Only stable tags (`vX.Y.Z`) publish to
PyPI, so a prerelease can never claim the stable version on the index.

## Testing the pipeline before the first real release

Push a prerelease tag first:

```bash
git tag -a v0.1.0-rc1 -m "blip v0.1.0-rc1"
git push origin v0.1.0-rc1
```

This runs the full build and creates a GitHub prerelease. Because it is marked
as a prerelease, `releases/latest` still ignores it. Test the assets with a
pinned version:

```bash
curl -fsSL https://github.com/picogeeks/blip/releases/download/v0.1.0-rc1/install.sh \
  | BLIP_VERSION=v0.1.0-rc1 bash
```

Once everything works, push the stable tag:

```bash
git tag -a v0.1.0 -m "blip v0.1.0"
git push origin v0.1.0
```

## Re-running a failed release

Open **Actions → Release → Run workflow** to do a build-only dry run. This
uploads artifacts but does not create a release.

To re-run a tag release, use **Re-run all jobs** on the failed run. The release
job is idempotent: it uploads assets with `--clobber` and re-publishes the draft
if it already exists.

If the tag itself is wrong:

```bash
git tag -d v0.1.0
git push origin :refs/tags/v0.1.0
# fix the version, commit, then tag again
```

Deleting a GitHub release does not delete the tag automatically, and vice
versa.

## What the workflow does

`validate`
- Checks that the tag matches `blip.VERSION`.
- Compiles `blip.py`.
- Enforces stdlib-only imports.
- Runs `--version`, `--help`, and `--history` smoke tests.

`build-macos`
- Builds on `macos-15` (arm64) and `macos-15-intel` (x86_64).
- PyInstaller ad-hoc signs the binary automatically.
- Verifies the signature and runs the binary.

`build-linux`
- Builds on `ubuntu-22.04` (x86_64) and `ubuntu-22.04-arm` (aarch64).
- Uses a pinned python-build-standalone release and verifies its checksum.
- Runs the binary on the build host.

`release`
- Downloads all build artifacts.
- Generates `SHA256SUMS`.
- Creates a draft release, uploads the assets, and publishes it.
- Prerelease tags are marked as prereleases.

`publish-pypi`
- Runs only for stable tags.
- Builds the sdist and wheel from the tagged source.
- Validates the metadata with `twine check`.
- Publishes with PyPI Trusted Publishing (OIDC) through the `pypi` environment.
- Installs the published package into a fresh virtual environment and runs
  `blip --version` and `blip --history` to confirm the index is serving it.

`verify-release`
- Downloads the public assets from the release.
- Verifies checksums.
- Runs the binaries on their native runners.
- Runs the published `install.sh` on each native runner and checks the
  installed binary.
- Tests the Linux x86_64 binary inside Ubuntu 20.04 and Rocky Linux 9
  containers as an older-glibc smoke test. The 2.17 floor itself comes from the
  pinned python-build-standalone toolchain.
- Tests the Linux aarch64 binary inside an ARM64 Ubuntu 20.04 container.

## Where to change things

| What | File |
| :--- | :--- |
| Version | `VERSION` in `blip.py` |
| Linux Python build | `PBS_RELEASE` / `PBS_VERSION` in `.github/workflows/release.yml` |
| PyInstaller version | `PYINSTALLER_VERSION` in `.github/workflows/release.yml` and `requirements-dev.txt` |
| Build flags | `scripts/build_macos_binary.sh`, `scripts/build_linux_binary.sh` |
| Release asset names | `scripts/build_*.sh`, `install.sh`, `.github/workflows/release.yml` |
| Installer banner | `LOGO_UNICODE` / `LOGO_ASCII` in `blip.py`; regenerate with `scripts/sync_install_logo.py` |
| Installer behavior | `install.sh` |
| Package metadata | `pyproject.toml` |
| PyPI publishing | `publish-pypi` in `.github/workflows/release.yml` |

When you change `PBS_RELEASE`, update `PBS_VERSION` to a CPython version that
exists in that release. Check the
[python-build-standalone releases](https://github.com/astral-sh/python-build-standalone/releases).

## Troubleshooting

**Tag/version mismatch**
The workflow fails if `v0.2.0` is pushed while `blip.VERSION` is still `0.1.0`.
Bump the version and push a new tag.

**Linux ARM64 runner unavailable**
`ubuntu-22.04-arm` only works for public repositories. If the repository is
private, use a paid larger ARM runner or build aarch64 under QEMU.

**macOS Gatekeeper warning**
The binaries are ad-hoc signed but not notarized. The install script removes
the quarantine attribute after download. If a user downloaded the binary with a
browser and gets a warning, they can run:

```bash
xattr -d com.apple.quarantine /path/to/blip
```

Notarization requires an Apple Developer account and can be added later.

**Old Linux distribution fails**
Check `ldd --version`. The native binaries target glibc 2.17+. Alpine/musl is
not supported by the native binaries. On musl systems, install from PyPI
instead:

```bash
pipx install blip-speedtest
```

**PyInstaller build fails on Linux**
Run `./scripts/build_linux_binary.sh x86_64` locally and read the Python
preflight output. It checks for `curses`, `sqlite3`, `ssl`, and a shared
`libpython`.

**PyPI rejects the version as already existing**
PyPI versions are immutable. Bump `VERSION`, commit, and tag a new release.
Yank a bad release on PyPI instead of trying to re-upload the same version.

**PyPI publish fails with an OIDC or trusted publisher error**
Confirm the pending publisher on PyPI matches owner `picogeeks`, repository
`blip`, workflow `release.yml`, and environment `pypi`. The job must have
`id-token: write`, and the tag must be stable (`vX.Y.Z`, no suffix).

**The PyPI description shows broken images or links**
PyPI renders the README from the package metadata without the repository
context. Keep images and doc links absolute (`https://github.com/...` or
`https://raw.githubusercontent.com/...`).

**A release was published with a bad asset**
Delete or replace the asset on the release page, or delete the release and
re-run the workflow. PyPI versions cannot be reused; yank a bad PyPI release
instead of re-uploading the same version.

## PyPI publishing

- Distribution name: `blip-speedtest`
- Command: `blip`
- Index: <https://pypi.org/project/blip-speedtest/>
- Authentication: PyPI Trusted Publishing (OIDC), no API token
- Trigger: stable tags only; prerelease tags skip the job
- Environment: `pypi`
- Job: `publish-pypi` in `.github/workflows/release.yml`

## Later phases

These are not implemented yet.

### Homebrew

- Create `picogeeks/homebrew-tap`.
- Add `Formula/blip.rb` that downloads the release binaries.
- Users run `brew install picogeeks/tap/blip`.
- A source/PyPI formula is the long-term path if the project is ever submitted
  to homebrew-core.

### AUR

- Create a `blip-bin` AUR package.
- `arch=('x86_64' 'aarch64')`
- `depends=('glibc' 'ncurses' 'ca-certificates')`
- Users run `yay -S blip-bin`.

### Native 32-bit / armv7

Out of scope for now. The supported matrix is macOS x86_64/arm64 and Linux
x86_64/aarch64.
