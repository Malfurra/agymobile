package dev.codedroid

import org.json.JSONObject

data class EngineEndpoint(
    val host: String,
    val port: Int,
    val token: String
) {
    fun baseUrl(): String = "http://$host:$port"

    companion object {
        fun fromStartJson(raw: String): EngineEndpoint {
            val obj = JSONObject(raw)
            val host = obj.optString("host", "127.0.0.1")
            val port = obj.optInt("port", 0)
            val token = obj.optString("token", "")
            require(port in 1..65535) { "Invalid loopback port returned by vscore: $port" }
            require(token.isNotEmpty()) { "Empty session token returned by vscore" }
            return EngineEndpoint(host = host, port = port, token = token)
        }
    }
}

/**
 * Direct JNI bridge into `libvscore.so` (`rust-core/src/lib.rs`).
 * Every method is annotated with `@JvmStatic` so it binds to the matching
 * `Java_dev_codedroid_NativeBridge_*` static JNI symbol with a `jclass` receiver.
 */
object NativeBridge {
    init {
        System.loadLibrary("vscore")
    }

    @JvmStatic
    external fun startEngine(
        nativeLibDir: String,
        prefixDir: String,
        webRootDir: String,
        extensionsDir: String,
        defaultWorkspaceDir: String
    ): String

    @JvmStatic
    external fun stopEngine(): Boolean

    @JvmStatic
    external fun getEngineInfo(): String

    @JvmStatic
    external fun ensureExtHostStarted(): String

    @JvmStatic
    external fun importCredentials(credentialsJson: String): String

    @JvmStatic
    external fun exportCredentials(): String?

    @JvmStatic
    external fun completeAuthCallback(callbackUrl: String): String

    @JvmStatic
    external fun getAuthStatus(): String

    @JvmStatic
    external fun logout(): String
}
