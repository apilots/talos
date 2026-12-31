plugins {
    kotlin("jvm")
    kotlin("plugin.serialization")
}

kotlin {
    jvmToolchain(17)
}

dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    api("org.jetbrains.kotlinx:kotlinx-serialization-json:1.8.1")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    testImplementation(kotlin("test-junit"))
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
}

sourceSets.test {
    resources {
        srcDir("../contracts")
        include("cases.json", "primary-outcomes.json", "gateway-http.json")
    }
}

tasks.register("writeS3Classpath") {
    dependsOn("testClasses")
    val outFile = layout.buildDirectory.file("s3-classpath.txt")
    outputs.file(outFile)
    doLast {
        val cp = sourceSets.test.get().runtimeClasspath.asPath
        outFile.get().asFile.apply {
            parentFile.mkdirs()
            writeText(cp)
        }
    }
}
