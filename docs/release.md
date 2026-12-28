# Releasing xfer

`scripts/release.mjs` (Node 24, run on the Windows signing machine) builds xfer for Windows, macOS and Linux from one
commit, signs it, and publishes it as a GitHub release on this repository. It has two lanes: a beta you can test, and
a release that is the same commit promoted.

```
node scripts/release.mjs --lane beta [--version 0.0.1] [--sha <40-hex>] [--dry-run] [--os windows,macos,linux]
node scripts/release.mjs --lane release --from v0.0.1-beta [--dry-run]
```

## Versions

Versions come from tags only. `0.0.0-dev` in the manifests is a placeholder that never offers an update.

- A beta is named `<x.y.z>-beta` (tag `v<x.y.z>-beta`). `<x.y.z>` is the highest version tag, betas and drafts
  included, plus one patch; with no tag the first is `0.0.1`. `--version` sets it by hand; the script stops when that
  version already has a beta. There is no `-beta.N`.
- A release is the same commit as a beta, rebuilt at `<x.y.z>` and published as `v<x.y.z>`, the latest release.
- The script writes the version into the exported `Cargo.toml` and `Cargo.lock` (so `xfer version`, the daemon and the
  app agree) and passes it to `cargo tauri build` as `--config` `version`. Nothing in the repository changes.

## Cut a beta

- Takes `origin/main` (or `--sha`, which must be an ancestor of it). It refuses a dirty working tree.
- Exports the commit with `git archive`, never the working tree, and builds every operating system from that export.
- Creates the prerelease `v<version>`. It is never the "latest" release.
- `--dry-run` builds and signs everything into `<scratch>/<version>` and tags and uploads nothing. It builds the local
  `HEAD` when no `--sha` is given, and says when that commit is not on `origin/main`. `--os` limits a dry run to some
  operating systems; a real run always builds all three.

## Promote it

```
node scripts/release.mjs --lane release --from v0.0.1-beta
```

Rebuilds the commit of that beta at `0.0.1` and publishes `v0.0.1` as the latest release. The binaries are rebuilt, not
copied, so they carry the release version and fresh signatures. It stops if `v0.0.1` already exists.

## Roll back

Releases only move forward: an installed app updates to a newer version only. To undo a bad release, build the last
good commit again under a newer version: cut a beta with `--sha <good commit>` (it takes the next patch), test it, and
promote it. The bad release stays on its page; the feeds now name the newer one. A published release is never edited or
deleted by the script.

## What a release holds

| Asset | What it is |
| --- | --- |
| `xfer_<version>_x64-setup.exe` | Windows NSIS installer (per user), Authenticode signed with a timestamp. It carries `xfer.exe` and `xfer_shell.dll`, both signed too. |
| `xfer_<version>_macos.dmg` | macOS disk image of a universal (Apple silicon and Intel) `xfer.app`, signed with a Developer ID identity, notarized and stapled. `xfer` is inside the app, in `Contents/MacOS`. |
| `xfer_<version>_macos.app.tar.gz` | The same app, the payload the macOS updater downloads. |
| `xfer_<version>_amd64.deb`, `xfer_<version>_amd64.AppImage` | Linux packages for x86_64 with WebKitGTK 4.1. They install `xfer` and `xfer-app` side by side. |
| `*.sig` | The updater signature of each update payload. |
| `SHA256SUMS.txt` | SHA-256 of every file above. |
| `latest.json` | The update manifest the app reads. |

The Linux packages are built in an Ubuntu 22.04 container, so they need glibc 2.35 or newer. Platform keys in
`latest.json`: `windows-x86_64`, `darwin-aarch64`, `darwin-x86_64`, `linux-x86_64`, `linux-x86_64-appimage` and
`linux-x86_64-deb`.

## Update feeds

The app reads one `latest.json` per track:

| Track | Feed |
| --- | --- |
| Release | `https://github.com/<repo>/releases/latest/download/latest.json` |
| Beta | `https://github.com/<repo>/releases/download/beta-channel/latest.json` |

`beta-channel` is a fixed prerelease that only holds the Beta track's `latest.json`. Every publish replaces it when the
new version is newer than the one in it, so the Beta feed names the newest beta or release. Nobody edits it by hand. If
the script fails after publishing, at the feed step, the release itself is complete: run
`gh release upload beta-channel <scratch>/<version>/latest.json --clobber` (or `gh release create beta-channel` with
that file the first time).

## Setup on the machine that releases

Everything personal lives outside the repository. The script reads `release.local.json` at the repository root (it is
gitignored; `XFER_RELEASE_CONFIG` names another file). These keys, each with an environment variable where one is named:

| Key | What it holds |
| --- | --- |
| `scratch` (`XFER_RELEASE_SCRATCH`) | Folder for builds and for the artifacts of each run. |
| `targetDir` | Cargo target directory of the Windows build, kept between runs. |
| `updaterKey` (`XFER_UPDATER_KEY`) | Path of the private updater key. |
| `windows.signCommand` (`XFER_SIGN_COMMAND`) | A `sign-command.json` (`{"cmd", "args"}` with one `%1`, timestamped). |
| `windows.toolCache` | Where `%LOCALAPPDATA%\tauri` must point on a PC that keeps `C:` clean. |
| `macos.ssh` (`XFER_MACOS_SSH`), `macos.shell`, `macos.scratch` | The Mac that builds, and where on it. |
| `macos.appleEnv`, `macos.keychain`, `macos.keychainPassFile`, `macos.buildLock` | Paths on the Mac: the App Store Connect key file (`ASC_KEY_ID`, `ASC_ISSUER_ID`, `ASC_KEY_PATH`, `APPLE_TEAM_ID`), the signing keychain, its password file and an optional build lock script. |
| `macos.arch` | `universal` (default) or `arm64`. |
| `linux.ssh` (`XFER_LINUX_SSH`), `linux.shell`, `linux.scratch`, `linux.command` | The Linux build host, where on it, and a prefix such as a job-slot wrapper that heavy commands run under. |

Needed on each machine:

- Windows: Node 24, `pnpm`, the Rust toolchain from `rust-toolchain.toml`, `cargo tauri` 2.12, `gh` logged in with
  rights to create releases, `pwsh`, and the signing tools `sign-command.json` names. Signing uses the cached `az login`
  of the account that owns the signing profile; the script checks it before the long build. Every build runs `pnpm`
  from inside `ui/`: corepack's `pnpm` takes its version from the `package.json` in the working folder, the repository
  root has none, and from there it runs corepack's newest pnpm, which refuses `ui/`'s pinned version.
- Mac: Rust, Node, `pnpm`, `cargo tauri`, Xcode command line tools, a Developer ID Application identity in the signing
  keychain and an App Store Connect API key for notarization.
- Linux host: Node, `pnpm`, `curl`, `podman` and network for the first image build (`scripts/linux.Containerfile`) and
  the first download of the AppImage runtime. `build-linux.sh` pins that runtime by sha256 and keeps it in the build
  cache, so the AppImage step no longer downloads it during the bundle. When type2-runtime's `continuous` release moves
  on and the cache is empty, the build stops and names the new digest; review that runtime and update
  `appimage_runtime_sha256`.

If `%LOCALAPPDATA%\tauri` becomes a real folder again (a Tauri build that did not go through the link wrote there),
`release.mjs` stops before the Windows build with `Tauri keeps its NSIS tools in ...`. Merge its newer `NSIS`,
`NSIS-3.13` and `NSIS-plugins` folders into `windows.toolCache`, remove the folder, and link it again:
`New-Item -ItemType Junction -Path "$env:LOCALAPPDATA\tauri" -Target <toolCache>`.

## The updater key

The app accepts an update only when it is signed with the minisign key whose public half is in
`app/tauri.conf.json` (`plugins.updater.pubkey`). The private key is a file with no password, outside every repository,
at the path in `updaterKey`. It never goes in a repository, a log or a chat.

- Back it up. A build signed with another key is rejected by every installed copy, so losing the key means every user
  installs the next version by hand. Keep a second copy on another machine, readable by its owner only.
- No build uses the key. The Mac and the Linux host build unsigned update payloads, and the script signs them on the
  signing machine after downloading them. Keep any backup copy on a machine of yours, readable by its owner only. The Windows setup is Authenticode signed first, because the updater signature
  covers the file's final bytes.
- Before the long build the script signs a probe with the key and checks it against the public key, and stops when they
  differ. After signing, it verifies every `.sig` against the public key, including the trusted comment, and checks that
  a copy of a payload with one byte changed is rejected.
- To make a new key: `cargo tauri signer generate --ci -p "" -w <path>`, put the public key in `app/tauri.conf.json`,
  and publish a build by hand-installed packages, because installed apps cannot verify updates from the new key.

## Signing

- Windows: the setup, `xfer-app.exe`, `xfer.exe` and `xfer_shell.dll` are signed with the Azure Artifact Signing
  profile through the sign command, with the Microsoft timestamp server. The script signs `xfer.exe` and
  `xfer_shell.dll` itself and stages those copies for the bundle, since Tauri signs only the app and the setup. It
  requires `Get-AuthenticodeSignature` to report `Valid` with a timestamp for each.
- macOS: Tauri signs `xfer-app` and the `xfer` sidecar with the hardened runtime and a secure timestamp, and notarizes
  and staples the app. The script then signs, notarizes and staples the disk image, and records `codesign`, `spctl`
  and `stapler` output in `evidence.txt`.
- Linux packages are not signed beyond the updater signature.

## Checks a run makes

- Before building: clean tree, the commit, the updater key, the Windows signing login, the tool cache location.
- Each operating system's output runs once. On Windows, `xfer.exe version` from the build prints the release version, and
  the binaries inside the setup are unpacked and checked for their signatures. On macOS and Linux, `xfer version` from the
  packaged copy prints it, and the app (on Linux under a virtual display) starts its daemon, which answers `xfer ls`,
  with a data directory of its own that is removed after.
- A real run then creates a draft release with every asset, publishes it, downloads it back and compares SHA-256 sums,
  signatures, the Authenticode signature of the setup, the tag's commit and `latest.json`; it turns the release back
  into a draft when anything differs. Only then does it update `beta-channel`.

## Where it runs

Builds run in `scratch`, one directory per version, removed when the run ends (`--keep-work` keeps them). Mac and Linux
builds run over `ssh` in their own scratch folders. A dry run leaves `<scratch>/<version>` with the artifacts, `logs/`
and `evidence.txt`.
