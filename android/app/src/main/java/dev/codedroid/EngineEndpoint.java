package dev.codedroid;

import org.json.JSONException;
import org.json.JSONObject;

/**
 * Immutable endpoint descriptor returned by the embedded Rust loopback engine.
 */
public final class EngineEndpoint {
    public final String host;
    public final int port;
    public final String token;

    public EngineEndpoint(String host, int port, String token) {
        this.host = host;
        this.port = port;
        this.token = token;
    }

    public String baseUrl() {
        return "http://" + host + ":" + port;
    }

    public static EngineEndpoint fromStartJson(String raw) {
        try {
            JSONObject obj = new JSONObject(raw);
            String host = obj.optString("host", "127.0.0.1");
            int port = obj.optInt("port", 0);
            String token = obj.optString("token", "");
            if (port < 1 || port > 65535) {
                throw new IllegalArgumentException("Invalid loopback port returned by vscore: " + port);
            }
            if (token.isEmpty()) {
                throw new IllegalArgumentException("Empty session token returned by vscore");
            }
            return new EngineEndpoint(host, port, token);
        } catch (JSONException err) {
            throw new IllegalArgumentException("Malformed start JSON from vscore", err);
        }
    }
}
