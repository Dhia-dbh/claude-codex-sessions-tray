# Releasing

1. Set the version in `Cargo.toml` (`[workspace.package] version`), add its entry to `CHANGELOG.md`, and commit.
2. Tag it and push the tag:

   ```sh
   git tag v1.2.3 && git push origin v1.2.3
   ```

`.github/workflows/release.yml` then builds, for x64 and arm64:

- `claude-codex-sessions-<version>-<arch>-setup.exe`, the installer (`packaging/windows/claude-codex-sessions.iss`);
- `claude-codex-sessions-<version>-<arch>-portable.zip`, the two programs and the license;

and publishes them in a GitHub Release with `SHA256SUMS.txt` and generated notes. Versions before 1.0, and tags
with a suffix (`v1.2.0-rc1`), are published as pre-releases. The workflow refuses a tag that
doesn't match the workspace version. Run by hand (Actions → Release → Run workflow), it builds the same files as
artifacts, without a release.

## Code signing

The programs and the installer aren't signed yet, so SmartScreen warns about them until they build a reputation.
Two ways to sign, both free or cheap for an open-source project:

- **[SignPath Foundation](https://signpath.org)**: free for open-source projects. Once the project is accepted, add
  the `signpath/github-action-submit-signing-request` step after the build in `release.yml`, for the two `.exe`
  files, and again for the setup after Inno Setup.
- **[Azure Trusted Signing](https://learn.microsoft.com/azure/trusted-signing/)**: a small monthly fee. Add
  `azure/trusted-signing-action` with the account's secrets, at the same two places.

Sign the programs before Inno Setup packs them, then sign the setup itself.

## winget

Once a release is out (signed preferably), submit it to [winget-pkgs](https://github.com/microsoft/winget-pkgs) with
[wingetcreate](https://github.com/microsoft/winget-create):

```powershell
wingetcreate new https://github.com/Dhia-dbh/claude-codex-sessions-tray/releases/download/v1.2.3/claude-codex-sessions-1.2.3-x64-setup.exe `
                 https://github.com/Dhia-dbh/claude-codex-sessions-tray/releases/download/v1.2.3/claude-codex-sessions-1.2.3-arm64-setup.exe
```

Package identifier `DhiaBenHamouda.ClaudeCodexSessions`, installer type `inno`, scope `user`. For later versions,
`wingetcreate update DhiaBenHamouda.ClaudeCodexSessions --version 1.2.4 --urls <x64 url> <arm64 url> --submit`.

## macOS (later)

The `macos` job in `release.yml` is a placeholder. The plan: a universal `.app` (the hook in `Contents/MacOS/`, hooks
pointing there), Developer ID signing and notarization, a `.dmg`, and a Homebrew cask.
