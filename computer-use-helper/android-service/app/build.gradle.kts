plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.futureos.cua"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.futureos.cua"
        minSdk = 24
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"
    }

    // Sources live at the android-service root so the module stays a thin
    // Gradle wrapper; point the app source set at that shared layout.
    sourceSets["main"].manifest.srcFile("../AndroidManifest.xml")
    sourceSets["main"].java.srcDirs("../src")
    sourceSets["main"].kotlin.srcDirs("../src")
    sourceSets["main"].res.srcDirs("../res")

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}
