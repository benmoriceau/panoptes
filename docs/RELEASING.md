# Releasing Panoptes

Panoptes ships without committing any binaries to Git. Releases are built and published from
GitHub Actions ([`.github/workflows/release.yml`](../.github/workflows/release.yml)) whenever a
version tag `vX.Y.Z` is pushed.

## One-Time Setup

1. **Create the Homebrew tap repository** `benmoriceau/homebrew-tap` (public, initialized with a
   default `main` branch).
2. **Add repository secrets** in `benmoriceau/panoptes` → *Settings → Secrets and variables → Actions*:
   - `HOMEBREW_TAP_TOKEN`: a fine-grained Personal Access Token with *Contents: Read and write*
     permission on `benmoriceau/homebrew-tap`.
   - `CARGO_REGISTRY_TOKEN`: a crates.io API token with publish permissions for
     `panoptes-dash-protocol`, `panoptes-dash-core`, `panoptes-dash-providers`, and `panoptes-dash`.

Both jobs skip gracefully when their secret is not set, so GitHub Releases still succeed while
setting up tokens.

## Cutting a Release

1. Update the workspace version in [`Cargo.toml`](../Cargo.toml) (`[workspace.package].version`
   and the internal crate versions under `[workspace.dependencies]`).
2. Run the full CI gate and package verification locally:
   ```bash
   make ci
   cargo package --workspace --no-verify --locked
   ```
3. Commit the version bump (including any `Cargo.lock` update) and push to `main`.
4. Tag and push the release:
   ```bash
   git tag v0.1.0
   git push origin v0.1.0
   ```

The `Release` workflow verifies the tag matches `Cargo.toml`, builds release tarballs for macOS
(`aarch64`, `x86_64`) and Linux (`x86_64-gnu`, `x86_64-musl`, `aarch64-gnu`), publishes them
with `SHA256SUMS.txt` and build provenance attestations to GitHub Releases, updates
`Formula/panoptes.rb` in `benmoriceau/homebrew-tap`, and publishes the crates to crates.io in
dependency order.
