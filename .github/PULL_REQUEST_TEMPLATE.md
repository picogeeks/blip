## Summary

<!-- Briefly describe what this PR changes and why. For networking, metric, or architectural changes, please explain any trade-offs in plain English. -->

**Related issue:** Closes #<!-- issue number, or remove if none -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] Networking / measurement change
- [ ] TUI / CLI UX improvement
- [ ] Documentation / packaging / chore

## How Has This Been Tested?

<!-- Describe the tests, OS/terminal environments, or benchmarks you ran. For TUI changes, screenshots or terminal captures are very helpful. -->

- [ ] `cargo test`
- [ ] `cargo fmt --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `python3 scripts/verify_release.py` *(runs version/doc parity + update checker, changelog, and server switching checks)*
- [ ] `python3 blip-bench/stage1_synthetic.py --assert` *(if touching speed-test engine or measurement math; plus `sudo python3 blip-bench/stage2_netem.py --assert` on Linux)*

## Checklist

- [ ] Changes are focused on a single concern (no unrelated refactors)
- [ ] Unit/integration tests run fully offline and do not touch `~/.blip/`
- [ ] Consistent across TUI and CLI modes (`--cli`, `--json`, `--csv`, `--privacy`, `--no-color`, `--no-unicode`) where applicable
- [ ] Documentation synced if behavior, flags, or engine math changed (`README.md`, `docs/methodology.md` + Section 6 changelog, `docs/glossary.md`, `AGENTS.md`, `man/blip.1`)
- [ ] For version releases: version bumped via `scripts/bump_version.py`, `CHANGELOG.md` updated, CI `benchmarks/public/releases.json` + `docs/benchmarks/index.html` regenerated (if engine changed), and post-release `picogeeks` release note queued (`src/content/notes/YYYY-MM-DD-blip-vXYZ.md`)
- [ ] No real `~/.blip/history.db` files or personal IP/network metadata included
