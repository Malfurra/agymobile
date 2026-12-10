# Keep Rust JNI entrypoints intact
-keep class dev.codedroid.NativeBridge {
    public static native <methods>;
}

# Keep Android WebView JavascriptInterface callbacks
-keepattributes JavascriptInterface
-keepattributes *Annotation*
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}

# Avoid stripping Crypto/Tink internals used by EncryptedSharedPreferences
-dontwarn com.google.crypto.tink.**
-keepclassmembers class * extends com.google.crypto.tink.shaded.protobuf.GeneratedMessageLite {
    <fields>;
}
