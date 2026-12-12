# Keep Rust JNI entrypoints intact
-keep class dev.codedroid.NativeBridge {
    public static native <methods>;
}

# Keep Android WebView JavascriptInterface callbacks under R8 full mode
-keepattributes JavascriptInterface,RuntimeVisibleAnnotations,AnnotationDefault,*Annotation*,Signature,InnerClasses,EnclosingMethod
-keep public class dev.codedroid.MainActivity$WebHostInterface {
    @android.webkit.JavascriptInterface public <methods>;
}
-keepclassmembers class * {
    @android.webkit.JavascriptInterface <methods>;
}
