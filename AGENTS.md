# AGENTS.md — AI Coding Agent Instructions

This repository contains the architectural blueprint and starter scaffold for **CodeDroid** — a 1:1 Visual Studio Code OSS port for Android backed by an ultra-lightweight Rust core (`libvscore.so`).

## Mandatory First Step
Before writing or modifying any code, read **`GEMINI.md`** in the repository root completely. It contains:
1. Strict engineering constraints (zero placeholders, 1:1 upstream VS Code Web workbench, Android `jniLibs/arm64-v8a/lib*.so` W^X compliance, sub-second cold start).
2. Wire protocol specifications (`/ws/vscode`, `/ws/pty/:session_id`, `/api/extensions/install-vsix`).
3. The sequential execution plan (**Phase 1 through Phase 4**) for generating all remaining Rust (`rust-core/src/`) and Kotlin (`android/app/src/main/java/`) source files.

## Rules
- Never leave `TODO`, `unimplemented!()`, or stubbed functions.
- Keep `jniLibs` strictly targeted to `arm64-v8a` with `lib*.so` naming so Android extracts binaries into an executable `nativeLibraryDir`.
- Start with **Phase 1** immediately when asked to implement the codebase.
