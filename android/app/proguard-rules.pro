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
