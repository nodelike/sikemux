# Mobile apps

The root `AGENTS.md` applies here too.

- The iPhone app is native SwiftUI in `mobile/ios`. `project.yml` is its XcodeGen spec
  (`xcodegen generate`; the `.xcodeproj` is build output), and pass
  `-derivedDataPath build/derived` to `xcodebuild` so DerivedData stays inside the checkout's
  ignored `build/` folder rather than global `~/Library/Developer/Xcode/DerivedData`.
  `mobile/ios/scripts/build-core.sh` builds `crates/sikemux-mobile` into
  `build/SikemuxCore.xcframework` with its Swift bindings, made by the crate's own
  `uniffi-bindgen` bin behind its `bindgen` feature, which the phone never links. Run it
  before the first Xcode build and after any change to the Rust the phone links. It also
  writes the core's types and the phone's calls into `Wire.generated.swift` with
  `scripts/generate-wire-types.mjs`, and the icons into `PhoneIcons.generated.swift` with
  `scripts/generate-notch-icons.mjs`, which needs the root's `pnpm install`. Both are build
  output, not committed. The app compiles the notch's
  `IconView.swift` by path rather than copying it.
- The Android app is native Kotlin + Jetpack Compose in `mobile/android`; read
  `mobile/android/AGENTS.md` before working there. `mobile/android/scripts/build-core.sh`
  builds `crates/sikemux-mobile` for Android (`cargo-ndk`), generates its UniFFI Kotlin
  bindings, writes `Wire.generated.kt` with `scripts/generate-wire-types.mjs`, and writes
  `PhoneIcons.generated.kt` with `scripts/generate-android-icons.mjs` (which needs the root's
  `pnpm install`). All generated files live under `app/build/generated/` inside `mobile/android`
  and are never committed.
- `shared/` holds TypeScript shared with the web share page (`server/app`), imported as
  `@shared/*`. `mobile/scripts/check-shared-imports.mjs` (run by the root `pnpm lint`) checks
  that it stays free of DOM-only packages outside `shared/` and `server/protocol`.
- Phone contract tests live in `mobile/test/*.node-test.mjs` and run with `node --test` in both
  root `pnpm check` and `Mobile CI`.
- Phone builds need rustup's Rust first on `PATH` as well; Homebrew's has no phone
  targets.
- Any iOS UI change (including daily phone ports) must build and visually inspect rendered
  iOS Simulator screenshots before landing; never verify Android-only or compile-only.
  Always drive simulators through `sim attach`, never `simctl boot`, `Simulator.app`, or Xcode;
  when multiple teammates work in parallel, one owns the simulator session (or the lead runs
  the check after merging) so simulators are never booted concurrently.
- The bindings UniFFI generates are build output; do not commit or hand-edit them.
- A new phone screen is mocked up in `mobile/design/screens.src.html` before it is built; run
  `node mobile/design/build.mjs --serve` to view it. Once a screen is built, its showcase
  pictures are the record, and the design file is not kept in step with it.
- Phone showcase fixtures live in `mobile/showcase/`; `node mobile/showcase/export.mjs` writes
  the JSON dataset consumed by both native phone apps in showcase mode.
- Phone stables wait days in store review, so the core keeps serving the store builds that
  `mobile/store-versions.json` lists, live and in review; CI's `node scripts/check-phone-compat.mjs`
  fails when main breaks one. Code kept only for one carries `phone-compat:` and that version (plus
  the JSON fields it puts right); edit the file when a build is approved or retired, and the check
  then points at the code to delete.
