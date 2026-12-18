# Cutting a release

Releases are produced entirely by the [`Release` workflow](.github/workflows/release.yml),
which runs when a `v*` tag is pushed. **Just push the tag — don't create the
release in the GitHub UI.** Creating it by hand publishes it immediately (which
bypasses the draft→publish safety gate below) and leaves a confusing duplicate
alongside the one the workflow makes.

## Steps

1. Bump `version` under `[workspace.package]` in the **root `Cargo.toml`** —
   that's the only place it lives; both crates inherit it via
   `version.workspace = true`. Then `cargo build` so `Cargo.lock` updates too,
   and commit.

   If you forget, the release workflow refuses the tag before creating a draft
   or pushing any image, rather than shipping binaries whose `--version`
   disagrees with the release name.
2. Merge to `main` and confirm CI is green.
3. Tag and push:
   ```sh
   git tag vX.Y.Z && git push origin vX.Y.Z
   ```
4. Watch it (`gh run watch` or the Actions tab). The workflow will:
   - create a **draft** release,
   - build binaries on native runners — macOS (arm64/x86_64), Linux
     (arm64/x86_64), Windows (x86_64) — and attach each archive plus a
     `.sha256`,
   - build and push the multi-arch container image to `ghcr.io/edsu/indice`
     (`:vX.Y.Z`, plus `:latest` for a final release),
   - only after every build succeeds, flip the release to **published**,
   - and, for a final release, point the Homebrew formula at it (below).

If any build fails the release stays a draft — delete it, fix, and re-tag (delete
the tag first: `git push origin :vX.Y.Z`).

## Prereleases

Tag with a pre-release suffix (e.g. `vX.Y.Z-rc1`): the image is published as
`:vX.Y.Z-rc1` but **not** `:latest`, and the Homebrew formula is left alone.

## The Homebrew tap

After a final release is published, the [`Homebrew tap` workflow](.github/workflows/homebrew.yml)
regenerates `Formula/indice.rb` in the
[`edsu/homebrew-indice`](https://github.com/edsu/homebrew-indice) tap with
`scripts/homebrew-formula.sh`, which reads the release's `.sha256` files, then
commits `indice X.Y.Z` and pushes. `brew upgrade indice` then picks up the new
version. If the formula is already current, the job passes without a commit.

If the job fails, fix the cause and run it again from the Actions tab
(**Homebrew tap → Run workflow**, with the tag), or update the tap by hand:

```sh
scripts/homebrew-formula.sh vX.Y.Z > ../homebrew-indice/Formula/indice.rb
cd ../homebrew-indice && git commit -am "indice X.Y.Z" && git push
```

Optionally check the result with `brew audit --tap edsu/indice indice` and
`brew install edsu/indice/indice`.

### Setting up the deploy key

The job pushes with an SSH deploy key that can write to the tap and nothing
else, kept in this repository's `HOMEBREW_TAP_DEPLOY_KEY` secret. Without it the
job fails, so a release never leaves the tap behind unnoticed. To create or
replace it:

```sh
ssh-keygen -t ed25519 -N "" -C "indice release workflow" -f tap-key
gh repo deploy-key add tap-key.pub --repo edsu/homebrew-indice --allow-write --title "indice release workflow"
gh secret set HOMEBREW_TAP_DEPLOY_KEY --repo edsu/indice < tap-key
rm tap-key tap-key.pub
```
