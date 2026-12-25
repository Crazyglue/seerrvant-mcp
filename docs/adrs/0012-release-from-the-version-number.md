# 12. Release when the version number changes

**Status:** Accepted, 2026-12-25

## Context

Releasing means publishing an image for two platforms, a Git tag and release notes. Doing that by hand is easy to get wrong, and the tag, the image and `Cargo.toml` can end up with different versions.

## Decision

The version in `Cargo.toml` is the only one anyone sets. After every merge to `main`, a workflow runs the checks. If that version has no Git tag yet, it publishes the images, then creates the tag and the GitHub release. The release notes come from that version's section in `CHANGELOG.md`, and the checks fail if there isn't one.

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a breaking change raises the middle number.

If the version already has a tag, the merge publishes a nightly image instead, with no Git tag or GitHub release.

| Merge | Image tags |
|---|---|
| New version | `0.1.0`, `0.1`, `latest`, `nightly` |
| Anything else | `nightly-<commit>`, `nightly` |

`nightly` always points to the newest merge, so it is never older than `latest`.

## Alternatives

- **Push a tag to release.** The tag and `Cargo.toml` can disagree, and it takes a step outside the pull request.
- **A bot that works out the version from commit messages.** It needs strict commit messages and permission to open pull requests, which is a lot for a project this size.

## Consequences

- A release is an ordinary pull request that can be reviewed.
- Merging a new version publishes it straight away.
- The tag is created last, so a failed release can be run again.
- Each platform also has its own tag, such as `0.1.0-arm64`. They exist only to build the shared ones.
- The `cache-amd64` and `cache-arm64` tags hold build layers, not images to run. Only merges to `main` write them, so a pull request can't change what gets published.
- Nightly images pile up, because nothing deletes old ones.
