# Releasing RawSuite - StarStacker

This guide covers building, packaging, and publishing a release of **RawSuite - StarStacker** to GitHub Releases.

## 1. Pre-Release Checks

Run workspace lint, tests, and target checks before tagging a release:

```powershell
cargo clippy --all-targets -- -D warnings
cargo fmt --check
cargo test
cargo check --all-targets
```

## 2. Bump Version & Commit

1. Update `version = "X.Y.Z"` in `Cargo.toml`.
2. Commit the version bump:
   ```powershell
   git add -A
   git commit -m "chore: bump version to vX.Y.Z"
   ```

## 3. Build & Package Release Zip

Run [package-release.bat](../package-release.bat) from the repository root:

```powershell
# Defaults to today's date (YYYY.MM.DD), builds --release, and creates zip + checksums.txt
.\package-release.bat

# Or specify a version explicitly / skip rebuild if target\release is already up to date
.\package-release.bat 2026.12.07
.\package-release.bat --skip-build
```

Outputs are written to `target\release\dist\`:
- `rawsuite-starstacker-v<version>-win64.zip` (`rawsuite-starstacker.exe`, `rawsuite-starstacker-cli.exe`, `README.md`, `LICENSE`)
- `checksums.txt` (SHA-256 checksum)

## 4. Push & Publish to GitHub Releases

### Option A: GitHub CLI (`gh`)

Install and authenticate `gh` once if not already set up:

```powershell
winget install GitHub.cli
gh auth login
```

Push `main` and publish the release:

```powershell
git push origin main
gh release create 2026.12.07 `
  --repo rakeshmalik91/rawsuite-starstacker `
  --title "rawsuite-starstacker2026.12.07" `
  --generate-notes `
  target\release\dist\rawsuite-starstacker-v2026.12.07-win64.zip `
  target\release\dist\checksums.txt
```

> [!NOTE]
> Release tags/versions use `YYYY.MM.DD` and release titles use `<app-name>-YYYY.MM.DD`.

### Option B: GitHub Web UI

1. Push your branch and tag (`git tag 2026.12.07; git push origin main 2026.12.07`).
2. Open **Releases → Draft a new release** on GitHub, select the `2026.12.07` tag, set title `rawsuite-starstacker2026.12.07`, attach `rawsuite-starstacker-v2026.12.07-win64.zip` and `checksums.txt`, and publish.
