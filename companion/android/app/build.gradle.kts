plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "app.perch.companion"
    compileSdk = 37

    defaultConfig {
        applicationId = "app.perch.companion"
        minSdk = 29 // Android 10: scoped Downloads via MediaStore, no storage permission.
        targetSdk = 36
        // Release builds take both from the tag (see .github/workflows/release.yml).
        versionCode = providers.environmentVariable("PERCH_VERSION_CODE").orNull?.toInt() ?: 1
        versionName = providers.environmentVariable("PERCH_VERSION_NAME").orNull ?: "1.0.0"
    }

    // Release signing from the environment; without a keystore the release build is unsigned.
    val keystore = providers.environmentVariable("PERCH_KEYSTORE").orNull
    signingConfigs {
        if (keystore != null) {
            create("release") {
                storeFile = file(keystore)
                storePassword = providers.environmentVariable("PERCH_KEYSTORE_PASSWORD").get()
                keyAlias = providers.environmentVariable("PERCH_KEY_ALIAS").get()
                keyPassword = providers.environmentVariable("PERCH_KEY_PASSWORD").get()
            }
        }
    }

    buildTypes {
        release {
            // No upload key here: sign with the debug key so the minified build can be tried on a
            // phone. Google Play refuses debug-signed uploads, so this can't be published by mistake.
            signingConfig = signingConfigs.getByName(if (keystore != null) "release" else "debug")
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures {
        compose = true
    }
}

dependencies {
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.lifecycle.runtime)
    implementation(libs.play.services.code.scanner)
    implementation(libs.installreferrer)
}
