
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.kotlin.plugin.serialization")
}

// The shared Go core (cmd/aide-mobile/android), built by gomobile before
// each build as Xcode builds the iPhone's (scripts/build-core.sh skips when
// nothing changed). -PskipCore builds with the library already there.
val coreAar = rootProject.file("build/core/aidecore.aar")
val buildCore by tasks.registering(Exec::class) {
    description = "Builds the shared Go core with gomobile"
    val script = rootProject.file("scripts/build-core.sh").absolutePath
    if (System.getProperty("os.name").lowercase().contains("win")) {
        commandLine("bash", script)
    } else {
        commandLine(script)
    }
    onlyIf { !project.hasProperty("skipCore") }
}

// The bots' faces (工单 #83): the Grok Bot engine ported from BotArk is kept once, in packages/ui/src/grok, and drawn
// with by the desktop; the app's engine page (assets/grok/host.js) gets the same file, and its license, at build time.
// Robolectric's Android image for the unit tests that render the app's pages (批 J): fetched by Gradle like any other
// dependency (cached, retried), and Robolectric reads it from there offline instead of downloading it itself mid-test,
// which fails on CI. The image goes with the Robolectric version below (4.15.1, SDK 35).
val robolectricImage: Configuration by configurations.creating { isTransitive = false }
val robolectricImageDir = layout.buildDirectory.dir("robolectric-image")
val syncRobolectricImage by tasks.registering(Sync::class) {
    from(robolectricImage)
    into(robolectricImageDir)
}

val grokAssets = layout.buildDirectory.dir("generated/grok-assets")
val copyGrokEngine by tasks.registering(Copy::class) {
    description = "Copies the bots' face engine from packages/ui"
    from(rootProject.file("../../packages/ui/src/grok")) { include("grokMotionEngine.js", "LICENSE") }
    into(grokAssets.map { it.dir("grok") })
}
// The account's and the devices' faces (工单 #100 / #106 / #109): the paths the desktop draws, kept once in packages/ui.
val copyFaces by tasks.registering(Copy::class) {
    description = "Copies the account's and the devices' faces from packages/ui"
    from(rootProject.file("../../packages/ui/src")) { include("faces.json") }
    into(grokAssets.map { it.dir("faces") })
}

// The version Android compares before installing an APK over the app (工单 #192): from the version, so each
// release installs over the one before. major*1_000_000 + minor*1_000 + patch of "X.Y.Z" (a pre-release, "1.2.3-rc1",
// takes its base version's); a development build ("0.0.0-dev") or anything else is 1. This must stay the same as
// versionCodeOf in src/main/java/io/aide/android/model/AppUpdate.kt, whose unit test checks the build's
// BuildConfig.VERSION_CODE against it (the release's build runs that test with its own version).
fun versionCodeOf(version: String): Int {
    val m = Regex("""^(\d{1,9})\.(\d{1,9})\.(\d{1,9})(?:-[0-9A-Za-z.-]+)?$""").matchEntire(version) ?: return 1
    val (major, minor, patch) = m.groupValues.drop(1).map { it.toLong() }
    if (minor >= 1000 || patch >= 1000 || major > 2100) throw GradleException("version $version can't be a versionCode: minor and patch must be below 1000")
    val code = major * 1_000_000 + minor * 1_000 + patch
    if (code > 2_100_000_000) throw GradleException("version $version can't be a versionCode: past 2100000000")
    return code.toInt().coerceAtLeast(1)
}
val appVersion = (project.findProperty("appVersion") as String?) ?: "0.0.0-dev"

// The release key's public half (scripts/release-pubkey.pem, as scripts/release-usekey.sh sets it): the app checks
// the update feed's signature with it (update/Updater.kt). Its base64 body, an X.509 SubjectPublicKeyInfo.
val releasePublicKey = rootProject.file("../../scripts/release-pubkey.pem").readLines()
    .filterNot { it.startsWith("-----") }.joinToString("").trim()

android {
    sourceSets.getByName("main").assets.srcDir(grokAssets)
    namespace = "io.aide.android"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.aide.android"
        // Android 11, as the core is built for (build-core.sh -androidapi 30).
        minSdk = 30
        targetSdk = 35
        versionCode = versionCodeOf(appVersion)
        versionName = appVersion
        buildConfigField("String", "RELEASE_PUBLIC_KEY", "\"$releasePublicKey\"")
        // The ABIs the core is built for (build-core.sh): phones and the emulator.
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    // The app's own key, the same for every build (the debug APK and a release
    // alike), so each version installs over the last (docs/android-app.md §6.1).
    // Only the environment names it: the keystore and its passwords are never in
    // the repository. Without AIDE_ANDROID_KEYSTORE (a build on one's own
    // computer) the build is signed with Gradle's debug key, as before.
    val appKeystore = System.getenv("AIDE_ANDROID_KEYSTORE").orEmpty()
    signingConfigs {
        if (appKeystore.isNotEmpty()) {
            create("app") {
                storeFile = file(appKeystore)
                storeType = "pkcs12"
                storePassword = System.getenv("AIDE_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("AIDE_ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("AIDE_ANDROID_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
            if (appKeystore.isNotEmpty()) signingConfig = signingConfigs.getByName("app")
        }
        // What is published and installed (工单 #55): not debuggable, so the system compiles the app and Compose's
        // own startup and scrolling profiles apply — a debuggable build scrolls far worse on a phone. It keeps the
        // identity the published APKs have had (io.aide.android.debug), so it installs over them, keeping the login;
        // without the app's key (a build on one's own computer) it is signed with Gradle's debug key, as before.
        release {
            isMinifyEnabled = false
            applicationIdSuffix = ".debug"
            signingConfig = signingConfigs.getByName(if (appKeystore.isNotEmpty()) "app" else "debug")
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
    packaging {
        jniLibs {
            // The core is one native library of about 45 MB per ABI: compressed
            // in the APK, extracted when installed.
            useLegacyPackaging = true
        }
    }
    testOptions {
        unitTests.isReturnDefaultValues = true
        // The page pictures (工单 #54, src/test/.../shots) render with Robolectric: only when asked (-Pshots), as
        // they fetch an Android image of their own and take a while; the unit tests run without them.
        unitTests.isIncludeAndroidResources = true
        unitTests.all {
            if (project.hasProperty("shots")) {
                it.systemProperty("roborazzi.test.record", "true")
                // -ProbolectricDir=<dir>: Robolectric's Android image fetched by hand, where it can't download it itself.
                (project.findProperty("robolectricDir") as String?)?.let { dir ->
                    it.systemProperty("robolectric.offline", "true")
                    it.systemProperty("robolectric.dependency.dir", dir)
                }
                it.filter.includeTestsMatching("io.aide.android.shots.*")
            } else {
                it.exclude("**/shots/**")
                it.dependsOn(syncRobolectricImage)
                it.systemProperty("robolectric.offline", "true")
                it.systemProperty("robolectric.dependency.dir", robolectricImageDir.get().asFile.absolutePath)
            }
        }
    }
}

kotlin {
    compilerOptions { jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
}

tasks.named("preBuild") { dependsOn(buildCore, copyGrokEngine, copyFaces) }

dependencies {
    implementation(files(coreAar))

    val composeBom = platform("androidx.compose:compose-bom:2025.08.00")
    implementation(composeBom)
    testImplementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-core")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")

    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.9.2")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.2")
    implementation("androidx.lifecycle:lifecycle-process:2.9.2")

    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.9.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")

    testImplementation("junit:junit:4.13.2")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.10.2")
    // The page pictures (-Pshots).
    testImplementation("org.robolectric:robolectric:4.15.1")
    robolectricImage("org.robolectric:android-all-instrumented:15-robolectric-12650502-i7")
    testImplementation("io.github.takahirom.roborazzi:roborazzi:1.46.1")
    testImplementation("io.github.takahirom.roborazzi:roborazzi-compose:1.46.1")
    testImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}
