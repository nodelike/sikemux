# Sikemux Native Android (`mobile/android/`)

The root `AGENTS.md` and `mobile/AGENTS.md` apply here too.

## Codecraft Properties

1. **One place per fact** — Core wire types (`Wire.generated.kt`), icons (`PhoneIcons.generated.kt`), and UniFFI bindings are generated into `app/build/generated/` (never committed or hand-edited). Theme tokens live only in `design/Palette.kt`. Haptic choreography lives only in `haptics/Haptics.kt`. Fonts are copied at build time from `../../helpers/notch/Fonts/` and `../../shared/fonts/` (no duplicate TTFs in git).
2. **Wrong is unrepresentable** — Decode Rust UniFFI JSON at the `core/` edge into `@Immutable` data classes, sealed interfaces, and `@JvmInline value class` IDs. Never pass raw `Map<String, Any?>` or untyped JSON into features or UI.
3. **Change stays local** — Strict vertical packages: `app/`, `core/`, `design/`, `haptics/`, `updates/`, `auth/`, `home/`, `chat/`, `asks/`, `artifacts/`, `terminals/`, `stash/`, `notify/`, `widgets/`, `lock/`, `settings/`, `share/`. Never create `utils/`, `helpers/`, or `common/` packages. Keep files under 400 lines.
4. **Dependencies point one way** — `design/` and `haptics/` depend on nothing else in the app. `core/` depends only on `uniffi.sikemux_mobile` and generated wire types. Feature packages depend on `core/`, `design/`, and `haptics/` — never on `app/` or circularly on each other. Core owns data semantics; Android owns only presentation (ADR 0010).
5. **Every line earns its place** — Manual constructor DI (`AppContainer`). Zero Hilt/Dagger/Koin, zero Clerk SDK, zero Material 2, zero `material-icons-extended`, zero Room, zero Jetpack Glance, zero `firebase-analytics`, zero third-party Markdown parsers. Every new dependency must be added to `gradle/libs.versions.toml` with its post-R8 KB cost justified.
6. **It tells the truth** — Use Sikemux vocabulary (`host`, `device`, `app`, `pair`, `link`, `sandbox`, `trigger`, `vault`, `site sign-in`, `org`, `seat`), prefix agent names with `@`, never show PII (email) in chrome, use real brand marks.
7. **Machines catch mistakes** — Zero Kotlin compiler warnings (`allWarningsAsErrors = true`), `ktlintCheck`, `detekt` + `checkArchitecture`, Compose stability reports (0 unstable UI classes), unit tests, and the `<= 15 MB` `arm64-v8a` APK size gate.

## Commands

Run with Zulu JDK 17 (`export JAVA_HOME=/Library/Java/JavaVirtualMachines/zulu-17.jdk/Contents/Home`):

```bash
./gradlew :app:ktlintCheck :app:detekt :app:testProdDebugUnitTest
./gradlew :app:assembleProdDebug :app:assembleDevDebug
./gradlew :app:assembleProdRelease -PenableComposeCompilerReports=true
```

## 120Hz & Xiaomi 17 Pro Haptics Discipline

- Frame budget is `8.33 ms` (120Hz). Annotate every UI state and token model `@Immutable`. Decode JSON and patch markdown off the main thread (`Dispatchers.Default`). Never allocate shaders, brushes, or lambdas unnecessarily in hot draw loops.
- Pause the AGSL backdrop (`BackdropPause.hold()`) during active scrolls, sheets, and background states.
- Fire haptics exclusively through `com.nodelike.sikemux.haptics.Haptics` (probes `VibratorManager` primitive support once, uses `VibrationAttributes.USAGE_TOUCH`, enforces a 35ms anti-fatigue throttle on scroll/drag ticks, never fires on streaming tokens).
