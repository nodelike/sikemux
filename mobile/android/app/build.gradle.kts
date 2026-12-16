import com.android.build.api.artifact.SingleArtifact
import org.gradle.api.DefaultTask
import org.gradle.api.GradleException
import org.gradle.api.file.ConfigurableFileCollection
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.tasks.InputDirectory
import org.gradle.api.tasks.InputFile
import org.gradle.api.tasks.InputFiles
import org.gradle.api.tasks.OutputDirectory
import org.gradle.api.tasks.OutputFile
import org.gradle.api.tasks.PathSensitive
import org.gradle.api.tasks.PathSensitivity
import org.gradle.api.tasks.TaskAction
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.android)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.google.services)
    alias(libs.plugins.ktlint)
    alias(libs.plugins.detekt)
}

abstract class SyncFontsTask : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val figtreeRegular: RegularFileProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val figtreeMedium: RegularFileProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val figtreeSemiBold: RegularFileProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val figtreeItalic: RegularFileProperty

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val jetbrainsMonoRegular: RegularFileProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun sync() {
        val fontDir = outputDir.get().asFile.resolve("font")
        fontDir.mkdirs()
        val copies =
            listOf(
                figtreeRegular.get().asFile to "figtree_regular.ttf",
                figtreeMedium.get().asFile to "figtree_medium.ttf",
                figtreeSemiBold.get().asFile to "figtree_semibold.ttf",
                figtreeItalic.get().asFile to "figtree_italic.ttf",
                jetbrainsMonoRegular.get().asFile to "jetbrains_mono_regular.ttf",
            )
        for ((src, destName) in copies) {
            src.copyTo(fontDir.resolve(destName), overwrite = true)
        }
    }
}

abstract class SyncShowcaseFixturesTask : DefaultTask() {
    @get:InputDirectory
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val recordedDir: DirectoryProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun sync() {
        val target = outputDir.get().asFile.resolve("showcase")
        target.mkdirs()
        recordedDir.get().asFile.listFiles().orEmpty()
            .filter { it.isFile && it.extension == "json" }
            .forEach { file -> file.copyTo(target.resolve(file.name), overwrite = true) }
    }
}

abstract class CheckArchitectureTask : DefaultTask() {
    @get:InputFiles
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val sourceDirs: ConfigurableFileCollection

    @TaskAction
    fun verify() {
        val violations = mutableListOf<String>()
        val forbiddenPackages = setOf("utils", "helpers", "common")
        val leafPackages = setOf("design", "haptics")

        sourceDirs.files.filter { it.exists() }.forEach { root ->
            root.walkTopDown()
                .filter { it.isFile && it.extension == "kt" }
                .forEach { file ->
                    val rel = "${root.parentFile.name}/${file.relativeTo(root).path}"
                    val lines = file.readLines()
                    if (lines.size > 400) {
                        violations += "$rel exceeds 400 lines (${lines.size} lines)"
                    }
                    val pkgLine =
                        lines.firstOrNull {
                            it.startsWith(
                                "package ",
                            )
                        }?.removePrefix("package ")?.trim().orEmpty()
                    val segments = pkgLine.split(".")
                    segments.firstOrNull { it in forbiddenPackages }?.let { bad ->
                        violations += "$rel uses forbidden package segment '$bad'"
                    }
                    val pkgBucket = segments.getOrNull(3)
                    val imports =
                        lines.filter { it.startsWith("import ") }
                            .map { it.removePrefix("import ").trim() }
                    if (pkgBucket in leafPackages) {
                        imports.filter { it.startsWith("com.nodelike.sikemux.") }.forEach { imp ->
                            val targetBucket = imp.removePrefix("com.nodelike.sikemux.").substringBefore(".")
                            val allowed =
                                targetBucket == pkgBucket || targetBucket == "R" || targetBucket == "BuildConfig"
                            if (!allowed) {
                                violations += "$rel ($pkgBucket/) must not import '$imp'"
                            }
                        }
                    }
                    if (pkgBucket != null && pkgBucket != "app") {
                        imports.filter { it.startsWith("com.nodelike.sikemux.app.") }.forEach { imp ->
                            violations += "$rel ($pkgBucket/) must not depend upward on app/ ('$imp')"
                        }
                    }
                    if (pkgLine != "com.nodelike.sikemux.chat.composer") {
                        val isNewChatHost =
                            rel.endsWith("/NewChatHostScreen.kt") || rel.endsWith("/NewChatHostSheets.kt")
                        if (!isNewChatHost) {
                            val composerParts =
                                setOf(
                                    "com.nodelike.sikemux.chat.composer.AttachSheet",
                                    "com.nodelike.sikemux.chat.composer.ComposerAttachments",
                                )
                            imports.filter { it in composerParts }.forEach { imp ->
                                violations += "$rel must reuse chat/composer/ instead of assembling '$imp' directly"
                            }
                        }
                        if (file.name.contains("Composer")) {
                            val textFields =
                                setOf(
                                    "androidx.compose.foundation.text.BasicTextField",
                                    "androidx.compose.material3.TextField",
                                    "androidx.compose.material3.OutlinedTextField",
                                )
                            imports.filter { it in textFields }.forEach { imp ->
                                violations +=
                                    "$rel must reuse chat/composer/ instead of building a composer with '$imp'"
                            }
                        }
                    }
                }
        }

        if (violations.isNotEmpty()) {
            throw GradleException("Architecture check failed:\n" + violations.joinToString("\n") { " - $it" })
        }
    }
}

abstract class VerifyPlayManifestTask : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val mergedManifest: RegularFileProperty

    @get:OutputFile
    abstract val stampFile: RegularFileProperty

    @TaskAction
    fun verify() {
        val text = mergedManifest.get().asFile.readText()
        val forbidden =
            listOf(
                "android.permission.REQUEST_INSTALL_PACKAGES",
                "ApkInstallReceiver",
            )
        val found = forbidden.filter { it in text }
        if (found.isNotEmpty()) {
            throw GradleException(
                "Play merged manifest contains forbidden direct-update entries: ${found.joinToString(", ")}",
            )
        }
        val out = stampFile.get().asFile
        out.parentFile.mkdirs()
        out.writeText("ok\n")
    }
}

val cargoLockProvider = providers.fileContents(layout.projectDirectory.file("../../../Cargo.lock")).asText
val expectedRustlsVersion = libs.versions.rustlsPlatformVerifier.get()
cargoLockProvider.orNull?.let { lockText ->
    val match = Regex("""name = "rustls-platform-verifier-android"\r?\nversion = "([^"]+)"""").find(lockText)
    if (match != null && match.groupValues[1] != expectedRustlsVersion) {
        throw GradleException(
            "rustls-platform-verifier version mismatch: Cargo.lock has ${match.groupValues[1]}, " +
                "libs.versions.toml has $expectedRustlsVersion",
        )
    }
}

fun computeVersionCode(version: String): Int {
    val match =
        Regex("""^(\d+)\.(\d+)\.(\d+)(?:-nightly\.(\d+))?$""").matchEntire(version)
            ?: throw GradleException("$version is not a valid Sikemux version (e.g. 0.2.1 or 0.2.1-nightly.3)")
    val major = match.groupValues[1].toInt()
    val minor = match.groupValues[2].toInt()
    val patch = match.groupValues[3].toInt()
    val nightly = match.groupValues[4].takeIf { it.isNotEmpty() }?.toInt()
    require(minor <= 99 && patch <= 99 && (nightly == null || nightly <= 998)) {
        "$version does not fit the Play versionCode scheme"
    }
    return major * 10_000_000 + minor * 100_000 + patch * 1_000 + (nightly ?: 999)
}

val appVersionName =
    providers.gradleProperty("versionName")
        .orElse(providers.environmentVariable("SIKEMUX_MOBILE_VERSION"))
        .orElse("0.2.1")
        .get()
val appVersionCode =
    providers.gradleProperty("versionCode").orNull?.toInt()
        ?: computeVersionCode(appVersionName)
val isBundleBuild = gradle.startParameter.taskNames.any { it.contains("bundle", ignoreCase = true) }
val requestedAbis =
    providers.gradleProperty("abiFilters").orNull
        ?.split(",")
        ?.map { it.trim() }
        ?.filter { it.isNotEmpty() }
        ?.takeIf { it.isNotEmpty() }
        ?: listOf("arm64-v8a", "x86_64")

val releaseJsonText =
    providers.fileContents(layout.projectDirectory.file("../../../server/protocol/src/release.json")).asText.get()

fun extractJsonString(
    block: String,
    key: String,
): String =
    Regex(""""$key"\s*:\s*"([^"]+)"""").find(block)?.groupValues?.get(1)
        ?: throw GradleException("release.json missing string '$key'")

fun extractJsonInt(
    block: String,
    key: String,
): Int =
    Regex(""""$key"\s*:\s*(\d+)""").find(block)?.groupValues?.get(1)?.toInt()
        ?: throw GradleException("release.json missing int '$key'")

val prodAccountsBlock =
    Regex(""""production"\s*:\s*\{[^}]*\}""").find(releaseJsonText)?.value
        ?: throw GradleException("release.json missing accounts.production")
val devAccountsBlock =
    Regex(""""dev"\s*:\s*\{[^}]*\}""").find(releaseJsonText)?.value
        ?: throw GradleException("release.json missing accounts.dev")
val accountRetentionBlock =
    Regex(""""account"\s*:\s*\{[^}]*\}""").find(releaseJsonText)?.value
        ?: throw GradleException("release.json missing account")

val prodClerkKey = extractJsonString(prodAccountsBlock, "clerkPublishableKey")
val prodApiUrl = extractJsonString(prodAccountsBlock, "apiUrl")
val devClerkKey = extractJsonString(devAccountsBlock, "clerkPublishableKey")
val devApiPort = extractJsonInt(devAccountsBlock, "apiPort")
val restorableDays = extractJsonInt(accountRetentionBlock, "restorableDays")
val backupDays = extractJsonInt(accountRetentionBlock, "backupDays")

android {
    namespace = "com.nodelike.sikemux"
    compileSdk = 36
    ndkVersion = "27.1.12297006"

    defaultConfig {
        applicationId = "com.nodelike.sikemux.mobile"
        minSdk = 28
        targetSdk = 36
        versionCode = appVersionCode
        versionName = appVersionName
        buildConfigField("int", "RESTORABLE_DAYS", restorableDays.toString())
        buildConfigField("int", "BACKUP_DAYS", backupDays.toString())
        buildConfigField(
            "String",
            "COMMIT",
            "\"${providers.environmentVariable("SIKEMUX_MOBILE_COMMIT").orElse("").get()}\"",
        )
        buildConfigField(
            "String",
            "CHANNEL",
            "\"${providers.environmentVariable("SIKEMUX_MOBILE_CHANNEL").orElse("").get()}\"",
        )
        buildConfigField(
            "boolean",
            "CRASH_REPORTS",
            (providers.environmentVariable("SIKEMUX_MOBILE_SENTRY").orNull == "1").toString(),
        )
        buildConfigField(
            "String",
            "SENTRY_RELEASE",
            "\"${providers.environmentVariable("SENTRY_RELEASE").orElse("").get()}\"",
        )
        buildConfigField(
            "String",
            "SENTRY_PROGUARD_UUID",
            "\"${providers.gradleProperty("sentryProguardUuid").orElse("").get()}\"",
        )
        if (isBundleBuild) {
            ndk {
                abiFilters += requestedAbis
            }
        }
    }

    androidResources {
        localeFilters += listOf("en")
    }

    flavorDimensions += "environment"
    productFlavors {
        create("prod") {
            dimension = "environment"
            manifestPlaceholders["appName"] = "Sikemux"
            manifestPlaceholders["appScheme"] = "sikemux"
            buildConfigField("boolean", "IS_DEV", "false")
            buildConfigField("String", "URL_SCHEME", "\"sikemux\"")
            buildConfigField("String", "API_URL", "\"$prodApiUrl\"")
            buildConfigField("String", "CLERK_PUBLISHABLE_KEY", "\"$prodClerkKey\"")
        }
        create("dev") {
            dimension = "environment"
            applicationIdSuffix = ".dev"
            manifestPlaceholders["appName"] = "Sikemux Dev"
            manifestPlaceholders["appScheme"] = "sikemux-dev"
            buildConfigField("boolean", "IS_DEV", "true")
            buildConfigField("String", "URL_SCHEME", "\"sikemux-dev\"")
            buildConfigField("String", "API_URL", "\"http://10.0.2.2:$devApiPort\"")
            buildConfigField("String", "CLERK_PUBLISHABLE_KEY", "\"$devClerkKey\"")
        }
    }

    val uploadKeystorePath = providers.environmentVariable("SIKEMUX_UPLOAD_KEYSTORE").orNull
    val uploadKeystorePassword = providers.environmentVariable("SIKEMUX_UPLOAD_PASSWORD").orNull

    signingConfigs {
        create("upload") {
            if (!uploadKeystorePath.isNullOrBlank()) {
                storeFile = file(uploadKeystorePath)
                storePassword = uploadKeystorePassword
                keyAlias = "upload"
                keyPassword = uploadKeystorePassword
            }
        }
    }

    buildTypes {
        debug {
            isMinifyEnabled = false
            buildConfigField("boolean", "IS_PLAY_DISTRIBUTION", "false")
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            buildConfigField("boolean", "IS_PLAY_DISTRIBUTION", "false")
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfig = if (!uploadKeystorePath.isNullOrBlank()) signingConfigs.getByName("upload") else null
        }
        create("play") {
            initWith(getByName("release"))
            matchingFallbacks += listOf("release")
            buildConfigField("boolean", "IS_PLAY_DISTRIBUTION", "true")
        }
    }

    splits {
        abi {
            isEnable = !isBundleBuild
            reset()
            include(*requestedAbis.toTypedArray())
            isUniversalApk = false
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
        dex {
            useLegacyPackaging = true
        }
        resources {
            excludes +=
                listOf(
                    "/META-INF/{AL2.0,LGPL2.1}",
                    "/META-INF/LICENSE*",
                    "/META-INF/**/LICENSE*",
                    "/META-INF/NOTICE*",
                    "/META-INF/DEPENDENCIES",
                    "/META-INF/*.version",
                    "/META-INF/*.kotlin_module",
                    "/META-INF/versions/9/previous-compilation-data.bin",
                    "/DebugProbesKt.bin",
                    "/kotlin-tooling-metadata.json",
                    "/*.proto",
                )
        }
    }

    sourceSets {
        getByName("main") {
            java.srcDirs(
                "src/generated/java",
                layout.buildDirectory.dir("generated/uniffi"),
                layout.buildDirectory.dir("generated/wire"),
                layout.buildDirectory.dir("generated/icons"),
                layout.buildDirectory.dir("generated/buddies"),
            )
        }
        getByName("debug") {
            java.srcDir("src/direct/java")
            manifest.srcFile("src/direct/AndroidManifest.xml")
        }
        getByName("release") {
            java.srcDir("src/direct/java")
            manifest.srcFile("src/direct/AndroidManifest.xml")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    testOptions {
        unitTests.all {
            it.useJUnitPlatform()
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget.set(JvmTarget.JVM_17)
        allWarningsAsErrors.set(true)
    }
}

composeCompiler {
    stabilityConfigurationFiles.add(layout.projectDirectory.file("compose-stability.conf"))
    val reportsRequested =
        project.findProperty("enableComposeCompilerReports") == "true" ||
            project.findProperty("composeCompilerReports") == "true"
    if (reportsRequested) {
        reportsDestination.set(layout.buildDirectory.dir("compose_compiler"))
        metricsDestination.set(layout.buildDirectory.dir("compose_compiler"))
    }
}

val syncFonts =
    tasks.register<SyncFontsTask>("syncFonts") {
        val repoRoot = layout.projectDirectory.dir("../../..")
        figtreeRegular.set(repoRoot.file("helpers/notch/Fonts/Figtree_400Regular.ttf"))
        figtreeMedium.set(repoRoot.file("helpers/notch/Fonts/Figtree_500Medium.ttf"))
        figtreeSemiBold.set(repoRoot.file("helpers/notch/Fonts/Figtree_600SemiBold.ttf"))
        figtreeItalic.set(repoRoot.file("shared/fonts/Figtree_400Regular_Italic.ttf"))
        jetbrainsMonoRegular.set(repoRoot.file("shared/fonts/JetBrainsMono_400Regular.ttf"))
        outputDir.set(layout.buildDirectory.dir("generated/res/fonts"))
    }

val syncShowcaseFixtures =
    tasks.register<SyncShowcaseFixturesTask>("syncShowcaseFixtures") {
        val repoRoot = layout.projectDirectory.dir("../../..")
        recordedDir.set(repoRoot.dir("mobile/showcase/recorded"))
        outputDir.set(layout.buildDirectory.dir("generated/assets/showcase"))
    }

val verifyPlayManifest = tasks.register("verifyPlayManifest")

androidComponents {
    beforeVariants { variant ->
        if (variant.flavorName == "dev" && variant.buildType == "play") {
            variant.enable = false
        }
    }
    onVariants { variant ->
        variant.sources.res?.addGeneratedSourceDirectory(syncFonts, SyncFontsTask::outputDir)
        if (variant.buildType == "debug") {
            variant.sources.assets?.addGeneratedSourceDirectory(
                syncShowcaseFixtures,
                SyncShowcaseFixturesTask::outputDir,
            )
        }
    }
    onVariants(selector().withBuildType("play")) { variant ->
        val taskName = "verify${variant.name.replaceFirstChar { it.uppercase() }}Manifest"
        val checkTask =
            tasks.register<VerifyPlayManifestTask>(taskName) {
                mergedManifest.set(variant.artifacts.get(SingleArtifact.MERGED_MANIFEST))
                stampFile.set(layout.buildDirectory.file("reports/${variant.name}-manifest-verified.txt"))
            }
        verifyPlayManifest.configure {
            dependsOn(checkTask)
        }
    }
}

val checkArchitecture =
    tasks.register<CheckArchitectureTask>("checkArchitecture") {
        sourceDirs.from("src/main/java", "src/direct/java", "src/play/java")
    }

ktlint {
    android.set(true)
    ignoreFailures.set(false)
    filter {
        exclude { entry -> entry.file.path.contains("/build/generated/") }
    }
}

detekt {
    buildUponDefaultConfig = true
    config.setFrom(files("${rootProject.projectDir}/config/detekt.yml"))
    source.setFrom(files("src/main/java", "src/direct/java", "src/play/java"))
}

tasks.named("detekt") {
    dependsOn(checkArchitecture)
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.ui.graphics)
    implementation(libs.androidx.compose.ui.tooling.preview)
    implementation(libs.androidx.compose.foundation)
    implementation(libs.androidx.compose.animation)
    implementation(libs.androidx.compose.material3)
    debugImplementation(libs.androidx.compose.ui.tooling)

    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.core.splashscreen)
    implementation(libs.androidx.lifecycle.runtime.compose)
    implementation(libs.androidx.lifecycle.process)
    implementation(libs.androidx.biometric)
    implementation(libs.androidx.browser)
    implementation(libs.androidx.credentials)
    implementation(libs.androidx.credentials.play.services)
    implementation(libs.google.googleid)

    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.kotlinx.serialization.json)
    implementation(libs.okhttp)
    "playImplementation"(libs.play.app.update.ktx)
    implementation(libs.firebase.messaging)
    implementation(libs.sentry.android.core)

    implementation(libs.jna) {
        artifact {
            type = "aar"
        }
    }
    implementation(libs.rustls.platform.verifier)

    testImplementation(libs.junit.jupiter.api)
    testRuntimeOnly(libs.junit.jupiter.engine)
    testRuntimeOnly(libs.junit.platform.launcher)
}
