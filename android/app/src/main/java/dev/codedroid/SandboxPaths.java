package dev.codedroid;

import java.io.File;

/**
 * Resolved sandbox directory layout for Singularity assets and workspaces.
 */
public final class SandboxPaths {
    public final File nativeLibDir;
    public final File prefixDir;
    public final File webRootDir;
    public final File agyRuntimeDir;
    public final File extensionsDir;
    public final File attachmentsDir;
    public final File defaultWorkspaceDir;

    public SandboxPaths(
            File nativeLibDir,
            File prefixDir,
            File webRootDir,
            File agyRuntimeDir,
            File extensionsDir,
            File attachmentsDir,
            File defaultWorkspaceDir
    ) {
        this.nativeLibDir = nativeLibDir;
        this.prefixDir = prefixDir;
        this.webRootDir = webRootDir;
        this.agyRuntimeDir = agyRuntimeDir;
        this.extensionsDir = extensionsDir;
        this.attachmentsDir = attachmentsDir;
        this.defaultWorkspaceDir = defaultWorkspaceDir;
    }
}
