import groovy.json.JsonOutput
import groovy.json.JsonSlurper
import java.io.DataOutputStream

plugins {
    id("com.android.library")
    kotlin("android")
    kotlin("plugin.compose")
}

// Pack the shared Web samples once at build time. Cold opening the editor should
// not allocate thousands of boxed JSON numbers before showing its controls.
val avatarSources = rootProject.file("../shared/agent-avatar/assets")
val avatarDirectory = layout.buildDirectory.dir("generated/agentAvatar")
val prepareAgentAvatar by tasks.registering(Sync::class) {
    from(avatarSources) { exclude("manifest.json") }
    into(avatarDirectory)
    val manifest = avatarSources.resolve("manifest.json")
    inputs.file(manifest)
    doLast {
        val catalog = JsonSlurper().parse(manifest) as Map<*, *>
        val tracks = catalog["tracks"] as Map<*, *>
        val output = avatarDirectory.get().asFile
        output.resolve("avatar.json").writeText(JsonOutput.toJson(catalog.filterKeys { it != "tracks" }))
        DataOutputStream(output.resolve("motions.bin").outputStream().buffered()).use { stream ->
            stream.writeInt(tracks.size)
            for ((name, frames) in tracks) {
                stream.writeUTF(name as String)
                stream.writeInt((frames as List<*>).size)
                for (frame in frames) {
                    require(frame is List<*> && frame.size == 21)
                    frame.forEach { stream.writeFloat((it as Number).toFloat()) }
                }
            }
        }
    }
}
tasks.named("preBuild").configure { dependsOn(prepareAgentAvatar) }

android {
    namespace = "love.talos.sessions"
    compileSdk = 35
    testOptions.targetSdk = 35

    defaultConfig {
        minSdk = 26
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    sourceSets["main"].assets.srcDir(avatarDirectory)
    buildFeatures { compose = true }
}

kotlin { jvmToolchain(17) }

dependencies {
    implementation(project(":core:storage"))
    implementation(project(":core:designsystem"))
    implementation(project(":sdk"))
    implementation("org.commonmark:commonmark:0.24.0")
    implementation("org.commonmark:commonmark-ext-gfm-tables:0.24.0")
    implementation(platform("androidx.compose:compose-bom:2025.05.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.0")
    implementation("androidx.compose.ui:ui")
    androidTestImplementation(platform("androidx.compose:compose-bom:2025.05.01"))
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
    androidTestImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
}
