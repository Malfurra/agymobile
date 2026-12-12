package dev.codedroid;

/**
 * Direct JNI bridge into `libvscore.so` (`rust-core/src/lib.rs`).
 * Every method binds to the matching `Java_dev_codedroid_NativeBridge_*`
 * static JNI symbol with a `jclass` receiver.
 */
public final class NativeBridge {
    static {
        System.loadLibrary("vscore");
    }

    private NativeBridge() {}

    public static native String startEngine(
            String nativeLibDir,
            String prefixDir,
            String webRootDir,
            String extensionsDir,
            String defaultWorkspaceDir
    );

    public static native boolean stopEngine();

    public static native String getEngineInfo();

    public static native String ensureExtHostStarted();

    public static native String importCredentials(String credentialsJson);

    public static native String exportCredentials();

    public static native String completeAuthCallback(String callbackUrl);

    public static native String getAuthStatus();

    public static native String logout();
}
