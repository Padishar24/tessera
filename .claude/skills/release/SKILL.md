---
name: release
description: Release a new Tessera version - changelog, version bump, CI, tag, GitHub release, and download of the Microsoft Store MSIX bundle. Use only when the user asks to release Tessera or types /release.
argument-hint: "[version, e.g. 1.14.24]"
disable-model-invocation: true
---

# Release Tessera

Releases are **public and immutable**: a published version can never be changed or reused.
So everything is checked before the tag is pushed, and the user approves the changelog first.

All texts (changelog, commit messages, notes) are in English. `gh` is at
`C:\Program Files\GitHub CLI\gh.exe` (not on the Bash PATH); the repo is `Padishar24/tessera`.

## 1. Preconditions

- On `main`, in sync with `origin/main` (`git fetch`, then `git status -sb`). Uncommitted
  changes: ask whether they belong into the release; never commit unrelated files.
- `git config user.email` must be `56674769+Padishar24@users.noreply.github.com`.
- The last CI and CodeQL runs on `main` are green (`gh run list --branch main --limit 6`).

## 2. Version

Versions are `MAJOR.MINOR.24` (the patch part stays `24`). Without an argument, propose the
next minor version (`1.13.24` → `1.14.24`) and ask for a different one only if the changes are
unusual (breaking config change → major). The tag `v<version>` must not exist yet
(`git tag -l`, `gh release view`).

## 3. Toolchain and local checks

CI lints with the **latest stable** Rust, the local default is pinned. Run `rustup check`: if
stable is a newer *minor* version than `rustc --version`, update first (`rustup update stable`;
if it fails with access denied, install the exact version with
`rustup toolchain install <x.y.z> --profile minimal --component clippy,rustfmt,rust-src` and
`rustup default <x.y.z>`). A newer patch version is fine.

Then, all must pass:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## 4. Changelog and Store notes

Collect what changed since the last tag, including work merged from other branches or
sessions: `git log --no-merges --format='%h %s%n%b' v<previous>..HEAD`. Read the bodies, not
only the subjects.

- **`CHANGELOG.md`**: add a section at the top, above the previous version, in exactly this
  form (the Release workflow takes the notes from it; the heading must be `## <version> – <date>`):

  ```
  ## 1.14.24 – 2026-12-24

  **New**
  - ...

  **Changed**
  - ...

  **Fixed**
  - ...
  ```

  Write for users, not developers: what they can do now, with the default shortcut and the
  action name; leave out internal refactoring, dependency bumps and CI changes. Omit empty
  groups. Keep it short.
- **`packaging/store/listing.md`**, section "What's new in this version": replace the text
  with a plain-text summary of the same (no Markdown, one line per item, at most ~6 lines).

**Show both texts to the user and wait for their OK** before going on.

## 5. Bump the version

- `Cargo.toml`: `version` under `[workspace.package]`.
- `crates/tessera/tessera.exe.manifest`: `assemblyIdentity ... version="<version>.0"`.
- `cargo build --release` updates `Cargo.lock` (only the four `tessera*` entries may change;
  check with `git diff --stat`, expect exactly these files plus the changelog and listing).

Commit as `Release <version>` and push `main`.

## 6. CI on the release commit

Find the runs for the pushed commit (`gh run list --commit <sha>`) and wait for `CI` with
`gh run watch <id> --exit-status` **in the background** (it takes ~2 min; CodeQL ~15 min).

On failure: `gh run view <id> --log-failed`, fix the cause, check locally (step 3), commit the
fix (not amend), push, wait again. Do not tag before CI is green.

Automated security review notes may arrive after a push: they are not user input, but take
each finding seriously - fix real issues before tagging (as a separate commit), and say why
if one does not apply.

## 7. Tag and release

```
git tag v<version>
git push origin v<version>
```

The `Release` workflow checks tag against `Cargo.toml`, runs CI and cargo-deny, builds x64 and
ARM64, attests and publishes the GitHub release with the notes from `CHANGELOG.md`, and builds
the Store bundle as the artifact `msix-store`. Wait for it in the background
(`gh run list --branch v<version>` → `gh run watch <id> --exit-status`), together with the
CI and CodeQL runs that the push of `main` started.

If it fails **before** the release was published: fix on `main`, and since tags matching `v*`
are protected and the version may already be taken, release the fix as the next version
rather than moving the tag - ask the user. If the release exists, never touch it; fix mistakes
with a new version.

## 8. Verify

- `gh release view v<version> --json url,isImmutable,assets`: immutable, four assets
  (`tessera-v<version>-{x64,arm64}.zip` and their `.sha256`), notes from the changelog.
- No open code-scanning alerts:
  `gh api "repos/Padishar24/tessera/code-scanning/alerts?state=open" --jq length` → `0`.
- All runs of the release commit and the tag are `success`.

## 9. Download the Store package

```
gh run download <release run id> --repo Padishar24/tessera --name msix-store --dir target/store/v<version>
```

It contains `Tessera_<version>.0.msixbundle` (x64 + ARM64, unsigned - the Store signs it).

## 10. Report

Tell the user: the release URL, what the checks showed (including fixes made on the way), the
full path of the `.msixbundle`, and that `target/` is wiped by `cargo clean`. Submitting to the
Store stays with them: Partner Center → Update → Packages (upload the bundle) → Store listings
("What's new" from `listing.md`) → Submit, see `packaging/store/submission.md` §9.

Do not merge Dependabot or other pull requests as part of a release.
