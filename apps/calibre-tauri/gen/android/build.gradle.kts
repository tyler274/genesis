// Top-level Gradle Kotlin DSL template for Calibre-RS Android (Tauri v2 + Rust wgpu Vulkan).
plugins {
    id("com.android.application") version "8.7.3" apply false
    id("org.jetbrains.kotlin.android") version "2.0.21" apply false
}

// Packaging metadata consumed by scripts/build-android.sh:
// - applicationId: moe.dabney.calibrers
// - minSdk: 26 (Android 8.0+ for AAudio + Vulkan 1.0/1.1)
// - targetSdk: 35
// - abiFilters: arm64-v8a, x86_64
// - rustFeatures: tauri-runtime,mobile-vulkan
// - assetsDir: app/src/main/assets/models (bundle-manifest.json + verified weights)
extra["calibreApplicationId"] = "moe.dabney.calibrers"
extra["calibreMinSdk"] = 26
extra["calibreTargetSdk"] = 35
extra["calibreRustFeatures"] = "tauri-runtime,mobile-vulkan"
extra["calibreWgpuBackend"] = "vulkan"
