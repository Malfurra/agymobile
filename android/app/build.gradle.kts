import java.io.File

plugins {
    id("com.android.application")
}

android {
    namespace = "dev.codedroid"
    compileSdk = 34

    defaultConfig {
        applicationId = "dev.singularity.app"
        minSdk = 26
        // Target API 28 (same as official Termux) so native Termux `pkg` ELF binaries
        // execute cleanly on Android 10–15 without SELinux app_data_file W^X kills.
        targetSdk = 28
        versionCode = (project.findProperty("appVersionCode") as? String)?.toIntOrNull() ?: 1
        versionName = (project.findProperty("appVersionName") as? String)?.takeIf { it.isNotBlank() } ?: "1.0.0"
    }

    val releaseKeystorePath = (project.findProperty("androidKeystorePath") as? String)
        ?: System.getenv("ANDROID_KEYSTORE_PATH")
    val explicitKeystoreFile = releaseKeystorePath?.takeIf { it.isNotBlank() }?.let { File(it) }
        ?.takeIf { it.isFile }
    val communityKeystoreFile = rootProject.file("signing/singularity-community.jks")
        .takeIf { it.isFile }
    val releaseKeystoreFile = explicitKeystoreFile ?: communityKeystoreFile

    signingConfigs {
        create("release") {
            if (releaseKeystoreFile != null) {
                val usingCommunity = explicitKeystoreFile == null && communityKeystoreFile != null
                storeFile = releaseKeystoreFile
                storePassword = (project.findProperty("androidKeystorePass") as? String)
                    ?: System.getenv("ANDROID_KEYSTORE_PASS")
                    ?: System.getenv("KEYSTORE_PASS")
                    ?: if (usingCommunity) "singularity-release" else null
                keyAlias = (project.findProperty("androidKeyAlias") as? String)
                    ?: System.getenv("ANDROID_KEY_ALIAS")
                    ?: System.getenv("KEY_ALIAS")
                    ?: if (usingCommunity) "singularity" else null
                keyPassword = (project.findProperty("androidKeyPass") as? String)
                    ?: System.getenv("ANDROID_KEY_PASS")
                    ?: System.getenv("KEY_PASS")
                    ?: if (usingCommunity) "singularity-release" else null
            }
        }
    }

    flavorDimensions += "abi"
    productFlavors {
        create("arm64") {
            dimension = "abi"
            ndk {
                abiFilters += listOf("arm64-v8a")
            }
        }
        create("bluestacks") {
            dimension = "abi"
            ndk {
                abiFilters += listOf("x86_64")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            signingConfig = if (releaseKeystoreFile != null) {
                signingConfigs.getByName("release")
            } else {
                signingConfigs.getByName("debug")
            }
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
            keepDebugSymbols += listOf("**/libgo*.so", "**/libyaegi.so")
        }
    }

    androidResources {
        noCompress += listOf("br", "wasm", "zip", "gz", "tgz", "xz", "zst")
    }

    lint {
        disable += listOf(
            "ExpiredTargetSdkVersion",
            "OldTargetApi",
            "ScopedStorage",
            "QueryAllPackagesPermission",
            "RequestInstallPackagesPolicy"
        )
        checkReleaseBuilds = false
        abortOnError = false
    }
}

dependencies {
    // Zero external libraries: 100% Android Platform SDK (API 26+) + pure Java
}
