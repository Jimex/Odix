plugins {
    id("com.android.application")
}

android {
    namespace = "io.github.jimex.odix.sample"
    compileSdk = 36

    defaultConfig {
        applicationId = "io.github.jimex.odix.sample"
        minSdk = 24
        targetSdk = 36
        versionCode = 1
        versionName = "1.0"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key so `assembleRelease` gives an installable APK.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // The bundled demo dictionary is copied out of the APK as is.
    androidResources {
        noCompress += listOf("odix", "zip")
    }
}

kotlin {
    jvmToolchain(17)
}
