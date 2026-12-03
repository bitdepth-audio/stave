# Cut a release

A framework release is a git tag that plugin suites pin. Nothing is
published to crates.io. `main` is protected (changes land only through
the merge queue), so `scripts/release.sh` cuts a release in two steps:
a pull request with the version bump, then the tag on the commit it
merged as.

## The script

```sh
scripts/release.sh prepare 0.6.0   # the version bump, as a pull request
scripts/release.sh tag 0.6.0       # once it has merged
```

Both refuse to start unless the version is `MAJOR.MINOR.PATCH`, the
working tree is clean and the tag `v<version>` does not exist yet.

`prepare`, from a checkout of `origin/main`'s newest commit with the
release notes `releases/v<version>.md` written:

1. sets `version` in the workspace `Cargo.toml`'s `[workspace.package]`
   (every crate inherits it), refreshes `Cargo.lock` with
   `cargo update --workspace`, and drops `(unreleased)` from the notes'
   title;
2. runs `scripts/semver-checks.sh` against the newest `v*` tag, so the
   new version number must allow the API change since the last release,
   and `scripts/check-local-leaks.sh`;
3. commits `Release v<version>` on the branch `prepare/v<version>`,
   pushes it and opens the pull request. Its CI runs every gate, and
   the merge queue lands it like any other change.

`tag`, once that pull request has merged: checks that `origin/main`'s
workspace version is `<version>`, makes the annotated tag `v<version>`
on `origin/main`, pushes the tag to every configured remote and
publishes the GitHub release from the notes.

## Semver checks

`scripts/semver-checks.sh [TAG]` runs `cargo-semver-checks` (0.51.0)
over the workspace with the tag as the baseline revision (by default the
newest `v*` tag in `HEAD`'s history). The tools, the example, the test
harness and the guide are not a published API: `stave-tools`,
`stave-cli`, `stave-bench`, `stave-fit`, `stave-play`, `stave-storybook`,
`stave-docsite`, `stave-tilt-vst3`, `stave-pluck`,
`stave-test` and `stave-guide` are excluded, and so is every package
the baseline tag does not have yet (the script names each one it
skips). Besides the release script, the `semver` job of the `deep`
workflow runs it on every push to a `release/*` branch, where a patch
release must not break the API it patches.

## After the tag

Plugin suites move to the new framework deliberately. In
[stave-plugins](https://github.com/stave-dsp/stave-plugins):

```sh
scripts/bump-framework.sh v0.3.0
```

`scripts/release.sh tag` prints this line when it finishes.

## Plugins during an API break

The `plugins against this change` job in CI builds and lints
stave-plugins against every framework change. It is not a required
check: between releases `main` may break the plugin API on purpose.
So that the job still says something during a planned break, give it a
stave-plugins branch that follows the break. `scripts/plugins-ref.sh`
picks the first of:

1. a `plugins-branch: <name>` line in the pull request's description
   or the commit message (the branch must exist, or the job fails);
2. a stave-plugins branch with the same name as the pull request's
   branch;
3. a stave-plugins branch `stave-<next>` or `stave-<major.minor>` of
   the release being prepared: the newest `releases/v<next>.md` beyond
   the workspace version (while `releases/v0.5.0.md` waits on 0.4.0,
   `stave-0.5.0` or `stave-0.5`);
4. stave-plugins' `main`.

For a break that lands in several pull requests, keep one
`stave-<next>` branch in stave-plugins migrated as each lands; once
the release is tagged, merge it into stave-plugins' `main` and run
`scripts/bump-framework.sh v<next>` there.
