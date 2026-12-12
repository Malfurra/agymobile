package dev.codedroid;

/**
 * Immutable engine lifecycle state snapshot published by {@link EngineService}.
 */
public final class EngineState {
    public enum Kind {
        STARTING,
        READY,
        FAILED,
        STOPPED
    }

    public final Kind kind;
    public final String message;
    public final EngineEndpoint endpoint;
    public final SandboxPaths paths;
    public final String initialAuthStatusJson;

    private EngineState(
            Kind kind,
            String message,
            EngineEndpoint endpoint,
            SandboxPaths paths,
            String initialAuthStatusJson
    ) {
        this.kind = kind;
        this.message = message;
        this.endpoint = endpoint;
        this.paths = paths;
        this.initialAuthStatusJson = initialAuthStatusJson;
    }

    public static EngineState starting(String message) {
        return new EngineState(Kind.STARTING, message, null, null, null);
    }

    public static EngineState ready(
            EngineEndpoint endpoint,
            SandboxPaths paths,
            String initialAuthStatusJson
    ) {
        return new EngineState(Kind.READY, null, endpoint, paths, initialAuthStatusJson);
    }

    public static EngineState failed(String message) {
        return new EngineState(Kind.FAILED, message, null, null, null);
    }

    public static EngineState stopped() {
        return new EngineState(Kind.STOPPED, null, null, null, null);
    }

    public EngineState withAuthStatus(String statusJson) {
        if (kind != Kind.READY) {
            return this;
        }
        return new EngineState(Kind.READY, null, endpoint, paths, statusJson);
    }
}
