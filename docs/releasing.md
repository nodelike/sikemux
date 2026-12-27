# Releasing

Releases publish from the **Release** GitHub Actions workflow, never from a laptop. Nightlies build themselves from `main` at most every 50 minutes, or immediately via `scripts/nightly.sh now` (see [Version numbers](#version-numbers)). Stable releases run on a **Tuesday & Friday release train** (~200–350 commits per stable), promoted from a soaked nightly with `scripts/promote.sh` (or previewed via `.github/workflows/promote.yml` with `dry_run: true`). Only the owner can push `release/*` branches and `v*` tags. The tag builds a candidate that only the staff feed serves, and the **Ship** workflow makes it stable by itself once it has soaked there (see [Shipping a stable release](#shipping-a-stable-release)):

```bash
scripts/promote.sh v0.6.4-nightly.1087
```

Pushes run only rustfmt and the commit-credit check locally (`.githooks/pre-push`); CI checks `main` one run at a time, and when pushes arrive faster than it runs only the newest waiting one runs. Tag a commit whose CI run is green or running: the release waits up to two hours for that run, and runs the checks itself when the commit has none, its run failed or it is still not done. `make build` builds the DMG against its size limit, which otherwise surfaces only in the Release run.

A run is titled with its tag, or with the commit for a nightly, and it stops if the tag disagrees with `package.json` or the release already exists. The workflow reads the version from `package.json` and builds, signs and verifies the Mac release while the full CI suite runs. No job that runs the build's dependencies holds signing material, and no job that holds it runs them or anything they built:

1. **Build the helpers** compiles the voice and simulator helpers (`scripts/release.sh --stage helpers`).
2. **Sign the helpers** signs them with the Developer ID (`scripts/sign-helper.sh`). The app is compiled with their SHA-256 and refuses any other download, so they are signed before it is built.
3. **Build the app** runs once the signed helpers are ready and compiles the app around them (`scripts/release.sh --stage compile`), while **Build the Mac core** compiles the core, which does not embed their hashes. Once the core arrives (`scripts/wait-for-artifact.sh`), the same job packs the unsigned app bundle around both, ad hoc signed (`scripts/release.sh --stage package`, with the core handed over as `PREBUILT_CORE`). Release builds skip creating an unsigned DMG here; local `make build` still packs and size-checks the DMG.
4. **Sign and notarize the app** signs the app on a fresh machine with Apple's tools and a Tauri CLI pinned by hash, notarizes it, packs and signs the updater archive, and compresses the ULMO DMG once around the signed app (`scripts/sign-mac.sh`).
5. **Verify the signed release** checks every signature, notarization ticket, hash, architecture and size, starts the signed CLI and helpers, and writes `latest.json` (`scripts/verify-release.sh`).

Beside it, `pnpm build:linux` (`scripts/build-linux.sh`) builds the GPUI app as the `.deb` and `.AppImage` for the machine it runs on, x86_64 and arm64, and the `Sikemux_<version>_<amd64|arm64>.tar.gz` the x86_64 Arch package is made from. The Release workflow and CI build them in an `ubuntu:22.04` container, so they run on its glibc 2.35 and newer (`OLDEST_APP_GLIBC` in `scripts/install.sh`), and `scripts/check-glibc.sh app` fails the build, naming the symbol, if any program or library in them asks for a newer one. The job compiles the app (`BUILD_STEP=compile`) while **Build the core of the Linux packages** builds their core on a machine of the same kind, then packs the app around that core (`BUILD_STEP=package`, with the core handed over as `PREBUILT_CORE`). The signing job signs both AppImages with the updater key, and the publish step adds them to the update feed as `linux-x86_64` and `linux-aarch64`, so an AppImage updates itself; the `.deb` updates through Sikemux's package repository (see [Package repositories](#package-repositories)), and the Arch package through pacman or the installer, whose command the app shows. Each Linux host core joins the feed the same way, as `host-linux-x86_64` and `host-linux-aarch64`, which a host's root update service reads. Once the builds and the checks pass, `scripts/publish-release.sh` publishes them together. A `-nightly.N` version goes to the staff channel at once and to nightly after a soak, and a plain version to the staff channel as a stable candidate; the workflow refuses any other prerelease. Before publishing, **Rehearse the update** (`.github/workflows/update-rehearsal.yml`) installs the latest stable host core with its own installer on Ubuntu, x86_64 and arm64, and has it update itself through its own root updater to the host cores this run signed, served from a stand-in github.com on the runner (`scripts/rehearse-host-update.sh`). The Mac app and the AppImage install an update only from their own window, so the staff machines that take each build first rehearse those, and report every update to Sentry. Only one nightly runs at a time, and each run keeps its built artifacts.

**Build the Arch package** makes `sikemux-bin-<version>-1-x86_64.pkg.tar.zst`, or `sikemux-nightly-bin-…` for a nightly, from the amd64 tarball in an `archlinux:latest` container, which has no arm64 image, so arm64 has no Arch package and the installer gives Arch on arm64 the AppImage (`packaging/arch/build-release.sh`). `packaging/arch/prepare.sh` writes the release's PKGBUILD from `packaging/arch/PKGBUILD`, pinned to the tarball's checksum, with its `.SRCINFO`. pacman sorts a version with its hyphen dropped, `0.6.1nightly.6`, below `0.6.1`, so a stable release overtakes its nightlies. Arch packages must hold only root-owned files, so the core is made setgid `sikemux` by `usr/lib/tmpfiles.d/sikemux.conf` after every install and upgrade, once `usr/lib/sysusers.d/sikemux.conf` has made the group. The job lints the package with namcap, installs it, upgrades it to a rebuild, and after each checks the core is setgid `root:sikemux`, `/var/lib/sikemux` is `770 root:sikemux`, every library the app needs is there and `sikemux-host --version` runs. The release publishes the tarball and the package. The job also writes `sikemux.db`, the index of a pacman repository holding just that package, and checks pacman lists the package from it.

The latest stable release is that pacman repository: pacman reads `sikemux.db` and the package from `releases/latest/download`, so it moves to each stable once Ship makes it latest, with nothing to update. On x86_64 Arch, the stable installer adds it to `/etc/pacman.conf` as `[sikemux]`, with `SigLevel = Required DatabaseRequired`, after trusting the archive key the release carries as `sikemux-archive.asc` (`pacman-key --add`, then `--lsign-key` with the key's fingerprint, which the installer pins). From then on `pacman -Syu` updates Sikemux with the rest of the system, and the core offers `sudo pacman -Syu` in place of the installer. The installer adds it only when the release carries `sikemux.db`.

Every release also publishes `scripts/install.sh` as `install.sh`, the installer made for its own files, and sikemux.com/install serves the latest stable release's copy. A change to the installer therefore reaches people only with a release, never with a push to `main`. The host job builds each core on AlmaLinux 9, whose glibc 2.34 is the oldest a host may have (`OLDEST_GLIBC` in `scripts/install.sh`, which refuses older systems), and `scripts/package-host.sh` fails, naming the symbol, if the core asks for a newer glibc than that. Before publishing, the host job installs the core it just built with that installer, twice, on that same AlmaLinux 9, from the files laid out as the release will have them (`scripts/smoke-host-install.sh`), and stops the release if either install fails. With `SIKEMUX_CHANNEL=nightly`, the stable installer hands over to the nightly's own `install.sh`. A separate job then signs each host core with the updater key (`scripts/sign-host.sh`), running nothing but a pinned Tauri CLI, and the release carries each signature beside its core as `.tar.gz.sig`: a host updating itself installs only a core that signature covers.

The Mac app and core ship stripped. Their release builds first move the symbols to a dSYM, which the release publishes beside the DMG as `Sikemux_<version>_aarch64.app.dSYM.zip` and `.core.dSYM.zip`. It names every function, and the file and line of every frame in Sikemux's own crates; a dependency's frames get no line, since every crate's line tables carried through the link's LTO need more memory than a runner has. A panic in any Sikemux process writes `~/.config/sikemux/autopsy/panic-*.json` with its message and line, and `sikemux doctor` lists the latest. `scripts/symbolicate.sh <report>` takes that file or a macOS crash report (`~/Library/Logs/DiagnosticReports/sikemux-*.ips`), downloads the matching dSYM and names every frame.

If a release fails before it publishes, fix it and move the tag onto the fix. Only the owner can move a release tag, and moving it starts a fresh run:

```bash
git tag -f v0.4.1 && git push -f origin v0.4.1
```

Every release takes its signing material from the `release` environment:

| Name                                                                                                                                       | Kind                               | Needed for                                                                                                 |
| ------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`                                                                          | secret                             | every release                                                                                              |
| `RELEASE_NOTARIZED`                                                                                                                        | variable, `1` to enable            | notarized releases                                                                                         |
| `APPLE_CERTIFICATE` (base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | secrets                            | notarized releases                                                                                         |
| `HOMEBREW_TAP_SSH_KEY`                                                                                                                     | secret                             | the Homebrew cask                                                                                          |
| `PACKAGES_SIGNING_KEY` (armored signing subkey), `PACKAGES_SIGNING_KEY_PASSWORD`                                                           | secrets                            | every release                                                                                              |
| `SIGNPATH_API_TOKEN`                                                                                                                       | secret                             | Windows Authenticode signing (`release` env for `release-signing`; `signpath-test` env for `test-signing`) |
| `SIGNPATH_RELEASE_SIGNING`                                                                                                                 | repository variable, `1` to enable | SignPath Authenticode signing on stable Windows releases                                                   |

In this workflow only the three signing jobs use the `release` environment, which holds the secrets and has no reviewer, and in Ship only its gate and the Homebrew update. The Bitbucket, Jira and Vercel OAuth client secrets and the Klipy API key are compiled into the core, so they are repository secrets the jobs that build a core read. A stable tag builds and publishes its candidate without asking; only shipping it waits on the owner. A nightly publishes as soon as its checks pass.

After a stable release publishes, **Update the Homebrew cask** downloads its DMG and pushes `Casks/sikemux.rb`, pinned to that DMG's checksum, to the `nodelike/homebrew-tap` repository (`packaging/homebrew/push-cask.sh`), so `brew install --cask nodelike/tap/sikemux` installs it. It pushes with a write deploy key on `nodelike/homebrew-tap`, stored as `HOMEBREW_TAP_SSH_KEY` in the `release` environment, and skips with a note in the run's summary while that is unset. Nightlies never go to Homebrew; the app updates itself either way, so the cask says `auto_updates`.

Run `scripts/release.sh` locally without `--publish` to preview a release: it runs the same steps in order, building, signing and verifying everything without touching GitHub. The build steps never see the signing material in their environment, but they run on a Mac whose keychain holds the Developer ID, so only the workflow keeps the two apart.

## Package repositories

The `.deb` adds a repository for its channel when installed (`packaging/linux/repository.sh`, joined to its install script by `scripts/build-linux.sh`), and removes it when removed (`packaging/linux/postrm.sh`). It names the channel's suite, `packages-stable` or `packages-nightly`, and the key the package installs beside it. apt reads the suite from the fixed GitHub release of that name. Its index names each `.deb` by its own release's folder (`v<version>/…`), so the packages stay where every release already puts them.

**Sign the Linux host cores and the AppImages** also runs `scripts/sign-packages.sh`. It writes the apt index once per suite the version may serve: nightly, and stable as well for a stable version, because apt stops when a suite's `Suite` changes. Each index comes as `Packages.xz` and `Packages.gz`, each with its own `InRelease`, `Release` and armored `Release.gpg`. Every signature is checked against the key before the job ends, and the release carries the indexes as `packages-index-<version>.tar`. It also signs `sikemux.db` and the Arch package with the same key, as binary detached `sikemux.db.sig` and `<package>.sig`, which the release carries beside them; with no signature inside the index, pacman fetches the package's from beside it.

A suite moves in the **Package repository** workflow (`.github/workflows/packages.yml`), one run per suite at a time. A stable release starts it for both suites, and moving the nightly feed starts it for nightly. Its move job (`scripts/move-package-suite.sh`) reads the target from the feeds, not from whoever started it, so the one run GitHub keeps when several wait still makes every move: stable follows the latest stable release, and nightly follows the nightly feed, or stable when stable is newer. A release without an index leaves the suite as it is. The move copies that release's index into the suite's release, signing nothing.

No apt client sees an index that disagrees with the signed file naming it. Each move switches the suite between `Packages.xz` and `Packages.gz`, so the file the previous `InRelease` names stays up. The new index goes up first. Then the new `InRelease` goes up as `InRelease.next`, the old one is deleted, and the new one is renamed into place. Only between those last two API calls, well under a second, is there no `InRelease`, and then apt reads `Release` and `Release.gpg`, which still name the previous index. Those two are replaced the same way, after the new `InRelease` is up. The previous index is deleted 60 seconds later, more than an apt that read the previous `InRelease` needs to fetch it.

The key was made once with `scripts/make-packages-key.sh`, which prints nothing secret. Its RSA 4096 primary key only certifies, and stays with its revocation certificate in `~/.config/sikemux/release/packages-signing-{primary,revocation}.asc` to back up off the Mac. Its passphrase is in the Keychain entry "Sikemux packages signing key". Only the signing subkey, `packages-signing-subkey.asc`, goes to the `release` environment, and it expires two years after it was made. Before then, extend it with the primary key, re-export the public key to `packaging/linux/sikemux-archive.asc` and the subkey to `PACKAGES_SIGNING_KEY`, and release, so every package installs the extended key. The public key is also fetched by hand from `packaging/linux/sikemux-archive.asc` on `main`.

## Omarchy

Omarchy installs Sikemux from its own package repository, pkgs.omarchy.org, not from the AUR. `packaging/omarchy/` holds the two upstream changes that put it there, made once and submitted in this order:

1. `omarchy-pkgs/pkgbuilds/sikemux-bin/`, a pull request to omacom/omarchy-pkgs. It is `packaging/arch/PKGBUILD` made to that repository's rules, for x86_64 from the amd64 tarball and aarch64 from the arm64 one: each tarball's checksum is pinned, the tarball is unpacked with `bsdtar --no-same-owner` so every file is root-owned, and `.omarchy/package.json` watches this repository's GitHub releases for stable `vX.Y.Z` tags. Set `pkgver` to a stable release that carries the tarball and run `updpkgsums` before submitting; the all-zero checksums stand in until then. Once it merges, their bot opens a pull request for each stable release and merges it when it builds, so a release needs nothing from us. Its `sikemux.sysusers` and `sikemux.tmpfiles` are copies of `packaging/arch/`'s: a change to either goes to omarchy-pkgs as a pull request with `pkgrel` bumped.
2. `omarchy/0001-Add-Sikemux-to-Install-AI.patch`, a pull request to omacom/omarchy once `sikemux-bin` is listed on pkgs.omarchy.org. It adds Sikemux to _Install > AI_ and _Remove > AI_, its mark to the Omarchy icon font, and `omarchy-remove-ai-sikemux`, which stops the core and its user service before dropping the package. That script names the service, `~/.local/share/com.nodelike.sikemux`, `~/.config/sikemux` and `/var/lib/sikemux/<uid>`, so moving any of them means a pull request there too. The install row shows on x86_64 and aarch64 alike, since Omarchy asks that its menu match across platforms.

## Community releases without an Apple Developer membership

The updater and Apple Gatekeeper trust different signatures. By default, `scripts/release.sh` makes a community release. It signs the updater archive with the Tauri updater key and applies an ad hoc code signature to the app and DMG.

Existing community installations can receive in-app updates. Fresh downloads are not notarized by Apple, so macOS may ask you to remove quarantine again. Keep the updater private key secure. Clients reject archives that do not match the public key bundled with the app. They also reject a file whose signed comment does not name that file and the version offered, a version no newer than the one running, and a nightly on the stable channel (`crates/sikemux-release`). A feed is not signed, so nothing it claims counts until the comment says the same.

Every release is a versioned GitHub release holding the build and its `latest.json`. The default channel follows the latest stable release's. A nightly requires a `-nightly.N` version and is published as a prerelease. Two moving releases hold only a `latest.json` each and point at one of these builds: `staff`, which the staff channel follows, and `nightly`, which the opt-in Nightly channel follows. `scripts/move-feed.sh` points one at a build by copying that build's `latest.json`, so moving a feed rebuilds nothing.

Stable is cut from a `release/<major.minor>` branch and nightly from `main`. A nightly targets whichever version comes next, whether that is a patch, a minor or a major, and a stable release of that version overtakes its nightlies for nightly users too.

## Version numbers

At most once every 50 minutes, the newest commit of `main` that passed CI becomes a nightly, with no bump commit. The **Nightly** workflow runs on an hourly schedule (`7 * * * *`) and when `CI` or `Release` finishes on `main`, so a failed or runner-starved `Release` wakes it immediately. Running `scripts/nightly.sh now [sha]` (or dispatching `nightly.yml` manually) bypasses the 50-minute cadence to build right away. `scripts/stamp-nightly.sh` gives that commit its version and notes in the run, never on `main`: the next stable version, then `-nightly.` and the number of commits since the last stable release left `main`, such as `0.6.1-nightly.2486`. A later commit always has a higher number. The next stable version is the one in `main`'s `package.json`, or the first patch after it not yet tagged stable. The notes list what each commit since the previous nightly changed in the app, by `scripts/release-notes.mjs`: its `Docs:` lines, or its subject when it has none. A commit that touches only CI, scripts, docs, tests or the server without a `Docs:` line is left out, and one marked `Docs: none` too. A `Nightly:` line is listed in a nightly's notes alone, so a stable's notes, drafted with `node scripts/release-notes.mjs app <last stable> <nightly>`, leave it out. When nothing is left, the notes say so. Mobile CI, Server and Docs do not hold a nightly back.

Only one nightly builds at a time, and `release.yml` sets `cancel-in-progress: false` so a new push or dispatch never kills an almost-finished nightly. Nightly measures `REPLACE_AFTER_MINUTES` (90 minutes) from `created_at` before queuing a newer build behind an active one. A commit whose CI failed never gets a nightly; the next green one ships what it held. When a nightly Release or `main`'s newest push CI run fails only because GitHub never assigned a runner (or a job waiting on an artifact from one), Nightly reruns only its failed jobs up to three times so finished builds stay warm; real failures stay red and Nightly's next run retries a nightly from scratch as before, so nobody starts Release by hand and the gate refuses `gh workflow run release.yml` from an agent. The publish step makes the `v<version>` tag itself: the "Protect nightly tags" ruleset lets Release create `v*-nightly.*` tags, while only the owner can move or delete them, and only the owner can create any other `v*` tag. GitHub refuses that tag on a commit whose workflow files no branch has, so Release first moves the `nightly-build` branch to the commit, and a workflow change on `main` during the build cannot stop the tag. Mobile release does the same with `mobile-nightly-build`. A tag made by the workflow starts no other workflow. The owner can still push a nightly tag by hand.

Both nightly and stable Mac builds compile their Rust crates through `sccache`, kept in the repository's Actions cache. The Mac app links with thin LTO on nightlies and fat LTO on stable, while `mac-core` keeps fat LTO on every channel so the DMG and updater stay within their size budgets.

Once **Publish** creates the GitHub release, it dispatches the **Windows download** workflow (`.github/workflows/windows-release.yml`) for both nightlies and stable releases. That builds and proves the x64 and arm64 Windows installers outside the Release run, signs them with the updater key (`scripts/sign-host.sh <version> windows`), attaches `Sikemux_<version>_<x64|arm64>-setup.exe` to the release, adds them to its `latest.json` as `windows-x86_64` and `windows-aarch64`, and repoints any feed already serving that release (`scripts/publish-windows.sh`). A failed Windows build leaves the published release as it is.

For open-source `nodelike/sikemux` Windows releases, Authenticode signing runs through SignPath Foundation (project `sikemux`, artifact configurations `windows-binaries` for `sikemux.exe` and `sikemux-host.exe` and `windows-installers` for the Inno Setup installers, verified by `packaging/windows/check-signature.ps1`). When the `SIGNPATH_RELEASE_SIGNING` repository variable is `1`, stable Windows runs submit to the `release-signing` policy (requiring one human approval in SignPath while Mac and Linux publish independently); nightlies stay Authenticode-unsigned so they never wait on manual approval. Dispatching `windows-release.yml` with `signing_policy=test-signing` (and empty `release_run`) exercises the full two-stage SignPath pipeline against `test-signing` using the least-privilege `signpath-test` environment without publishing anything.

A published nightly reaches the `staff` feed at once. Release then starts **Nightly soak**, which waits 5 minutes while it runs on staff machines, checks Sentry for zero crashes, failed updates, or rollbacks, and then moves the `nightly` feed to it unless a newer build is already there or it was pulled. On the owner's Mac:

- `scripts/nightly.sh why` says what each feed serves and whether nightlies are held.
- `scripts/nightly.sh now [sha]` dispatches an on-demand nightly immediately, bypassing the 50-minute cadence.
- `scripts/nightly.sh hold "<reason>"` stops Nightly from starting builds, through the `NIGHTLY_HOLD` repository variable, and `scripts/nightly.sh unhold` lets them go again.
- `scripts/nightly.sh pull <version>` marks a published build pulled, so the nightly feed never takes it, and moves any feed that serves it back to the newest build before it that was not pulled. Updaters install only newer versions, so a machine that already runs the pulled build keeps it until the next nightly ships. Fix forward.

CI on `main` never cancels a run that has started, so each run that starts gives a verdict, and of the pushes that arrive while it runs only the newest is checked next. Only Clippy on macOS and the GPUI app's tests take a Mac; the rest of a run is on Linux, since GitHub's macOS runners are scarce and a job no Mac takes within about 15 minutes is cancelled. Checking every push would still queue runs behind each other and delay the newest verdict, which is the one a nightly needs.

A nightly is a prerelease of the next stable release. After a stable `0.x.y`, `main`'s nightlies are `0.x.(y+1)-nightly.N` by themselves, or `0.(x+1).0-nightly.N` once `main`'s `package.json` is set to `0.(x+1).0` for a bigger one. Stable releases follow a **Tuesday & Friday release train** (~200–350 commits per stable), each a promoted nightly.

## Promoting a nightly to stable

A nightly that has been in use becomes stable without anything newer from `main`. Run `scripts/promote.sh` locally as the repository owner (`.github/workflows/promote.yml` supports `dry_run: true` previews only, since `release/*` and `v*` tags are owner-only protected refs and `GITHUB_TOKEN` pushes do not trigger `release.yml`):

```bash
scripts/promote.sh v0.6.4-nightly.1087 --dry-run
scripts/promote.sh v0.6.4-nightly.1087
```

Without touching the working tree, `scripts/promote.sh` builds on `release/<major.minor>`:

1. A merge commit whose tree is identical to that nightly's tagged commit (or the nightly commit itself when starting a new `release/<major.minor>` line).
2. A bump commit that updates `package.json`, `[workspace.package]` in `Cargo.toml`, only workspace crate versions in `Cargo.lock` (via `cargo metadata`, leaving third-party crates untouched), and `RELEASE_NOTES.md` via `scripts/release-notes.mjs` (stripping `Nightly:` lines).
3. The `v<version>` tag on that commit.

None of this lands on `main`. Commits made to `main` meanwhile stay out of the release. When `Release` runs on a pure promotion tag whose promoted commit already passed `ci.yml` on `main` and whose diff touches only `{package.json, Cargo.toml, Cargo.lock, RELEASE_NOTES.md}`, it skips the duplicate full CI run and runs fast **Promotion checks** (`cargo metadata --locked` and `scripts/check-phone-compat.mjs`) instead.

## Shipping a stable release

A stable tag's Release run publishes its build as a prerelease and points the staff feed at it, so staff machines run the files that will ship. It makes no latest release, moves no package suite, and leaves Homebrew alone. While a candidate builds and while it waits, the staff feed keeps to it: new nightlies still publish and soak, but leave the staff feed alone, which also never moves back to an older build. A nightly of the next release that reached staff first would keep staff Macs from ever updating to the candidate, so nobody needs to hold nightlies around a stable tag.

**Ship** (`.github/workflows/ship.yml`) starts when Release publishes the candidate and checks readiness via `scripts/ship-gate.sh`. Standard candidates wait 30 minutes on `staff` and at least 2 Macs (or as many Macs as took the most-installed of the last five staff nightlies, minimum 1). When the candidate is a pure promotion of a nightly that already soaked at least 30 minutes on `staff` with at least 1 Mac update and zero Sentry crashes, failed updates, or rollbacks, `ship-gate.sh` fast-tracks the candidate gate to a 10-minute smoke check and 1 Mac update. While the candidate is still short of its soak or Macs, the run starts the next one 10 minutes later, until it ships or the gate goes red; `gh workflow run ship.yml -f version=0.6.1` starts the chain again by hand, and with no version it takes the candidate the staff feed serves. Once it all passes, `scripts/ship-release.sh`, with nobody asked, marks the candidate the latest release, which is the stable feed, the installer and the site's download, and moves both package suites, and then the cask and the AUR follow. Nothing is built, so that takes about a minute.

To reject a candidate before it ships, `scripts/nightly.sh pull <version>` marks it pulled and moves the staff feed back. Its version is spent, and the next candidate takes the next patch.

## Rolling back a stable release

If a shipped stable release is broken, roll back the latest release pointer, download page, pacman repo, and apt `stable` suite in one command:

```bash
scripts/rollback-stable.sh 0.6.3 --dry-run
scripts/rollback-stable.sh 0.6.3
```

`scripts/rollback-stable.sh` marks the broken latest release as `(pulled)` prerelease, restores `v<prev-version>` as `--latest`, and triggers `packages.yml -f suite=stable`. Existing installations already on the broken version stay on it until a newer stable ships (in-app updaters only install strictly newer versions), so follow up with a fix-forward release.

## Hotfixes

A hotfix is the next release, shipped early. Fix the bug on `main`, ship a nightly (`scripts/nightly.sh now`), and promote that nightly to stable (`scripts/promote.sh`). It takes the version the nightlies were already building toward, so nothing collides, and it carries whatever else is on `main`.

Cherry-pick onto `release/<major.minor>` only when `main` holds something too risky to ship, such as a half-finished refactor during a security fix. The cherry-picked hotfix then takes the version the nightlies are building toward, and the updater takes the newest version across both channels, so first bump `main` to the patch after it and publish that nightly. Then cherry-pick only the fix onto the release branch, bump to the claimed patch, write short notes and tag it. Never merge a release branch into `main`, or `main` into a release branch.

## Committing to a release branch from the shared checkout

Several agents work in one checkout at once, so never check out `release/*`, stash, or use a worktree. For normal promotions, run `scripts/promote.sh <nightly-tag> [version]`, which builds the commits from objects with a temporary index and pushes them by id.

To cherry-pick a single fix onto a release branch without checking it out:

```bash
release=release/0.6 fix=<commit on main>
base=$(git rev-parse "origin/${release}")
out=$(git merge-tree --write-tree --merge-base="${fix}^" "${base}" "${fix}") || { echo "${out}"; echo "conflict: fix it on the release branch by hand"; }
picked=$(git commit-tree "${out%%$'\n'*}" -p "${base}" -m "$(git log -1 --format=%B "${fix}")")
```

The push to `release/*` fails unless it fast-forwards, and only the owner may push to these branches or push a `v*` tag.

## Running the release script

```bash
./scripts/release.sh 0.3.5 "Release notes"
./scripts/release.sh 0.4.0-nightly.1 "Nightly notes" --nightly
```

If you have an Apple Developer membership, set `RELEASE_NOTARIZED=1` with the Developer ID and notarization environment variables. The release script then requires a successful Gatekeeper assessment and stapled notarization tickets, and fails without them.

## Releasing the phone app

The phone app releases from the **Mobile release** workflow. As on the Mac, the jobs that install and build the dependencies hold no signing key, and the jobs on the `release` environment that sign and upload never run them or anything they built.

A nightly is cut by itself each time CI or Mobile CI passes on a push to `main` that changed what the phones build from (`mobile/`, `shared/`, and the `sikemux-mobile`, `sikemux-wire` and `sikemux-client` crates) since the last phone release. One builds at a time, and of the pushes waiting only the newest gets the next run; `scripts/nightly.sh hold` holds these too. `mobile/scripts/plan-release.sh` gives it the next `-nightly.N` of `mobile/ios/project.yml`'s `MARKETING_VERSION`, or of the patch after it once that version shipped stable, and notes by the same rule from the commits that touched the phone, all written in the run, never on `main`. The publish step makes its `mobile-v*-nightly.*` tag. Nightlies go to testers: direct APK downloads (with `nightly-android.json` self-update manifest on the `nightly` release), the closed test on Play's alpha track, and TestFlight's internal group, which needs no review. External TestFlight testers get the newest of them once a day, through Apple's beta review.

A stable release starts from a `mobile-v<version>` tag, which only the owner can push, on a commit whose phone code a nightly of that version was built from; only `mobile/RELEASE_NOTES.md`, the stable's notes, may differ. Nothing is rebuilt for the iPhone: the build that nightly sent to TestFlight goes up for App Store review. Android is rebuilt from the same code as the stable release.

```bash
git tag mobile-v0.2.1 && git push origin mobile-v0.2.1
```

`MARKETING_VERSION` in `mobile/ios/project.yml` holds the shared plain phone version, such as `0.2.1`, because iOS refuses anything else. A release is either that version, which is stable, or that version with `-nightly.N`. The run stops if a tag is not a release of that version.

Android needs a version code that grows with every upload. `mobile/scripts/version-code.mjs` derives it from the version: `0.5.0-nightly.3` is `500003`, and `0.5.0` itself is `500999`, so a stable build always follows its own nightlies. Minor and patch numbers stay below 100, and nightlies below 999. An iPhone stable keeps its nightly's build number, so the app counts itself as the stable when the App Store installed it. The iOS build number is the same code, and the app reads its release back from it to compare with the oldest version `GET /v1/network` allows.

The run checks the native Android app (`ktlintCheck`, `detekt`, `checkArchitecture`, `testProdDebugUnitTest`), builds the Rust client with the small `mobile` profile, verifies the 15 MiB / 16 KB ELF gate (`mobile/android/scripts/check-apk-size.mjs`), and builds the `arm64-v8a` APK and Play app bundle unsigned. A separate job signs them with the Play upload key, using only the Android SDK's `zipalign` and `apksigner` and the JDK's `jarsigner`, and refuses either unless it carries the upload key's certificate. A third job publishes them. It attaches the APK to a GitHub release of the tag, marked a prerelease for a nightly, and never as the latest release: sikemux.com takes its Mac download from that one. For nightlies, it also generates `nightly-android.json` (`mobile/android/scripts/write-nightly-manifest.mjs`) from the signed APK and uploads it to both the tag release and the fixed `nightly` prerelease so sideloaded builds self-update via `NightlyUpdater.kt` (which verifies both SHA-256 and the pinned upload signing certificate). Last, it puts the app bundle on Google Play: a nightly on the closed test's alpha track, and a stable release on production, where it starts with 10% of phones (the app's first production release reaches every phone at once, since Google Play stages only updates). Once it holds up, widen it with `node mobile/scripts/play-release.mjs rollout 0.5`, then `rollout 1` for every phone, with the service account's key in `PLAY_SERVICE_ACCOUNT`. Google Play keeps production closed until the closed test has had 12 testers for 14 days, so a stable tag fails at that step until then.

Every phone release needs its notes in `mobile/RELEASE_NOTES.md`, committed before the tag: a `# <version>` heading, then what changed in plain text, at most 500 characters. Google Play shows them as "What's new" and the GitHub release opens with them. The run checks the file before it builds and stops if the heading is for another version, so `node mobile/scripts/play-release.mjs notes <version>` shows what Google Play will get.

| Name                      | Kind   | Holds                                                                                         |
| ------------------------- | ------ | --------------------------------------------------------------------------------------------- |
| `ANDROID_UPLOAD_KEYSTORE` | secret | the upload keystore, base64                                                                   |
| `ANDROID_UPLOAD_PASSWORD` | secret | its password, which is also the key's own password                                            |
| `PLAY_SERVICE_ACCOUNT`    | secret | the `sikemux-play-release` service account's JSON key, allowed to release in the Play Console |

The same run builds the native iPhone app (`mobile/ios`) on a macOS runner and sends it to TestFlight, as build number the version code above, and with the short commit in its `SikemuxCommit` Info.plist key for the account sheet. The build job builds the Rust client for the device with the `mobile` profile (`mobile/ios/scripts/build-core.sh --profile mobile --device-only`), generates the Xcode project with XcodeGen and archives the Release configuration unsigned, then signs the archive ad hoc with each bundle's entitlements (`mobile/ios/scripts/entitlements.mjs`), because Xcode takes them from the archive when it exports. A separate job on a fresh runner then exports the archive with the App Store Connect API key: Xcode makes or fetches the distribution certificate and the profiles for the app and its extensions itself. A fresh runner has no development certificate, so Xcode makes one each run; the run first revokes the ones earlier runs made, named "Created via API", before Apple's certificate limit refuses a new one. Internal testers get each build once Apple has processed it. The run then waits for that processing and sets "What to Test" from `mobile/RELEASE_NOTES.md` (`mobile/ios/scripts/testflight-release.mjs internal`). The **TestFlight external** workflow (`.github/workflows/testflight-external.yml`) runs once a day, apart from the release: it adds the newest processed build to the external Testers group and submits it for beta review (`testflight-release.mjs external`), and leaves it for the next day while another build is in review. Apple lets one build of a version be in review at a time. A stable tag builds nothing for the iPhone: it submits its nightly's build for App Store review, set to release itself once Apple approves it (`testflight-release.mjs app-store`); an older version still open for editing is renamed to this one, since Apple keeps one open at a time. Neither phone app uses over-the-air updates: every change reaches iPhone and Android as a new build. The archive's dSYMs, with the Swift's and the Rust client's debug info, go to the `sikemux-mobile` Sentry project with `SENTRY_AUTH_TOKEN`, and only this build carries the Sentry address, so dev builds never report.

The app brings its own standard encryption (TLS and QUIC from rustls) and is not sold in France. For that answer, standard algorithms in addition to Apple's and no sale in France, App Store Connect records a build as using no non-exempt encryption, so the app says so itself with `ITSAppUsesNonExemptEncryption` set to false and builds skip the question. Selling in France needs a French encryption declaration first, and then the key changes to the code App Store Connect gives for it.

| Name                          | Kind   | Holds                                                     |
| ----------------------------- | ------ | --------------------------------------------------------- |
| `APP_STORE_CONNECT_KEY`       | secret | the "Sikemux CI" App Store Connect API key (Admin), `.p8` |
| `APP_STORE_CONNECT_KEY_ID`    | secret | its key id                                                |
| `APP_STORE_CONNECT_ISSUER_ID` | secret | the team's issuer id                                      |

Locally the key is at `~/.config/sikemux/release/app-store-connect-W6MR4F94W3.p8`.

Locally, sign release builds with `SIKEMUX_UPLOAD_KEYSTORE` and `SIKEMUX_UPLOAD_PASSWORD` (the keystore at `~/.config/sikemux/release/upload.keystore` and its password from the Keychain entry "Sikemux Android upload key") when running `./gradlew :app:assembleProdRelease` in `mobile/android`.

### Android nightly self-updates

Sideloaded native Android builds check `https://github.com/nodelike/sikemux/releases/download/nightly/nightly-android.json` (`NightlyUpdater.kt`), verify the downloaded APK's SHA-256 and pinned upload signing certificate (`4b29a5636b54e630aee1a7037c2cf4f182b7a140ffed36c6a38cafdd2529b32b`), and hand off installation to the system package installer. Play Store installs update through Play In-App Updates (`PlayUpdater.kt`). `GET /updates/manifest` stays as a minimal `204 No Content` stub while older store builds remain in `mobile/store-versions.json`.
