# Master Specification: CodeDroid — 1:1 VS Code OSS for Android (Rust Core + Pre-Installed `agy` CLI + Subscription-Gated Agent Prompt Board)

Act as a Principal Systems, Mobile, and Compilers Architect specializing in Rust (`aarch64-linux-android`), Android NDK/JNI, VS Code OSS internals (`microsoft/vscode`), and agentic CLI runtimes.

Your objective is to design and implement a production-ready Android application (`.apk`) that delivers a **1:1 authentic Visual Studio Code OSS experience** backed by an **ultra-lightweight Rust core (`libvscore.so`)**, featuring:
1. **Pre-installed & pre-configured Antigravity CLI (`agy`)** inside the Android app sandbox.
2. **An integrated "Agent Prompt Board" (Papan Prompt)** inside the IDE UI with **universal file attachment** (any file type/folder/image/log) and a **Model Selector**.
3. **Mandatory Subscription OAuth Login Gate** so all AI inference and token usage strictly consume the user's existing subscription plan rather than raw pay-as-you-go API keys.

---

### Strict Engineering Rules
- **Zero Placeholders:** Never emit `// TODO`, `unimplemented!()`, or stubbed functions. Every Rust, Kotlin, TypeScript/JS, and shell file must be complete and compilable.
- **Lightweight Mobile Footprint:** Use Android System WebView (zero bundled Chromium). Compile Rust with `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`.
- **Android 10+ W^X & SELinux Compliance:** Package all native executables inside `android/app/src/main/jniLibs/arm64-v8a/` as `lib*.so` (`libvscore.so`, `libnode.so`, `librg.so`, `libgit.so`, `libbash.so`, and `libagy.so` if native or shimmed via `libnode.so`) with `android:extractNativeLibs="true"` and `jniLibs.useLegacyPackaging = true`. On startup, Rust symlinks them into `$PREFIX/bin` and prepends `$PREFIX/bin` to `PATH`.

---

### Core Architecture & Feature Specifications

#### 1. 1:1 VS Code OSS Workbench + Rust PTY + Full `.vsix` Support
- **Upstream Workbench:** Bundle stripped, Brotli-compressed **VS Code OSS Web Workbench** (`openvscode-server` web client) patched with Open VSX Registry (`https://open-vsx.org/vscode/gallery`) so all themes, keybindings, Command Palette (`Ctrl+Shift+P`), and `.vsix` extensions work identically to desktop VS Code.
- **Rust Core (`tokio` + `axum`):** Serves static assets over `127.0.0.1:<ephemeral_port>` secured by a constant-time (`subtle::ConstantTimeEq`) 256-bit `OsRng` session token, provides POSIX `FileSystemProvider` RPCs + debounced `inotify` watching, and runs the Node.js Extension Host (`libnode.so --max-old-space-size=512`) lazily in the background.
- **Rust PTY Terminal:** Connect VS Code's `xterm.js` terminal directly to a multi-session Rust PTY backend (`libc::openpty` + `TIOCSWINSZ` resize over `/ws/pty/:session_id`) with an IME-synchronized native Kotlin Accessory Keybar (`Esc`, `Tab`, `Ctrl`, `Alt`, arrows, code symbols).

#### 2. Pre-Installed `agy` CLI Inside the Android Sandbox
- Bundle the **Antigravity CLI (`agy`)** inside the APK assets/jniLibs so it is ready immediately on first launch with zero manual installation:
  - Create an executable wrapper `$PREFIX/bin/agy` (backed by `<nativeLibraryDir>/libnode.so` or `<nativeLibraryDir>/libagy.so`) with `HOME`, `XDG_CONFIG_HOME=$PREFIX/etc`, `TMPDIR`, and `PATH=$PREFIX/bin:$PATH` pre-configured.
  - Ensure `agy` is accessible both interactively inside the integrated Rust PTY terminal (`agy`, `agy auth status`, `agy models list`) and programmatically via the Rust backend runner.

#### 3. Mandatory Subscription Account Login Gate (Token & Quota Tracking)
- **Authentication Enforcement:** Disable prompt submission in the Agent Prompt Board and CLI runner until the user signs in with their subscription account.
- **OAuth 2.0 PKCE + Loopback / Deep-Link Flow:**
  - Implement a dedicated auth bridge in Rust (`/api/auth/login`, `/api/auth/callback`, `/api/auth/status`, `/api/auth/logout`) and Kotlin (`CustomTabsIntent` + `codedroid://auth/callback` intent filter).
  - Tapping **"Sign in with Subscription Account"** opens Android Chrome Custom Tabs to complete the OAuth PKCE login flow (or `agy auth login` browser handshake), exchanges the authorization code for subscription session/refresh tokens, and persists credentials encrypted via **Android Keystore (`EncryptedSharedPreferences`)** + synced to `$XDG_CONFIG_HOME/agy/credentials.json` (mode `0600`).
  - Automatically refresh expired access tokens in the background so sessions remain active across app restarts, ensuring all usage counts strictly against the user's subscription quota.
  - Expose live account status (`authenticated: bool`, `email`, `subscription_tier`, `quota_status`) to the Prompt Board header.

#### 4. Integrated Agent Prompt Board ("Papan Prompt") in the IDE
Build a dedicated, collapsible **Agent Prompt Board** docked in the VS Code workbench (accessible via an Activity Bar icon and mobile quick-toggle button) with the following components:
- **Lock Screen State (When Logged Out):** Renders a clean login gate explaining that subscription sign-in is required to route tokens through the user's plan, with a one-tap **"Login Akun Langganan"** button.
- **Universal File & Context Attacher (`@` & `+ Attach Any File`):**
  - Supports typing `@` in the prompt box for fuzzy workspace file/folder autocomplete.
  - Provides an **`+ Attach File`** button supporting:
    1. Any file/folder from the current workspace or `/storage/emulated/0`.
    2. Arbitrary external files via Android's system file picker (`ActivityResultContracts.OpenDocument` with `*/*` MIME type — source code, `.pdf`, `.png`/`.jpg` UI mockups, `.json`, `.csv`, `.log`, `.zip`, etc.).
    3. Quick-attach chips for **Active Editor Selection** and **Last Terminal Output**.
  - Renders attached items as removable chips showing file icon, filename, format badge, and size, passing them cleanly as file/context arguments to `agy`.
- **Model Selector Dropdown:**
  - Interactive selector pill next to the Send button populated dynamically from `agy models list --json` (with fallback defaults such as `gemini-3.1-pro`, `gemini-3-flash`, `claude-sonnet-4-6`, `claude-opus-4-6`).
  - Passes `--model <selected_model_id>` to every `agy` execution and remembers the user's last selected model.
- **Streaming Response & Live Workspace Diff Stream:**
  - `POST /api/agent/run` spawns `agy` in non-interactive streaming mode (`--model <id> --files <attached_paths...> --prompt <text>`) inside the active workspace directory and streams stdout/structured events over `/ws/agent/:run_id`.
  - Renders streaming markdown explanations, tool execution logs, and clickable modified-file cards that open side-by-side diffs directly in the VS Code editor.

---

### Phased Implementation Plan (Execute Sequentially)

Examine the existing scaffold files in this repository (`Cargo.toml`, `rust-core/Cargo.toml`, `scripts/`, `web-patches/`, `android/`), update dependencies/manifests as needed for `CustomTabsIntent` + `EncryptedSharedPreferences` + `/api/auth/*` + `/api/agent/*`, and generate full, compilable code in strict order:

1. **Phase 1 — Rust Core, Auth Session Manager & `agy` CLI Supervisor (`rust-core/src/`):**
   - `config.rs` & `lib.rs`: Initialize `$PREFIX/bin` symlinks (`node`, `rg`, `git`, `bash`, `agy`), session token, and JNI entrypoints.
   - `auth/mod.rs`: OAuth PKCE state generator, loopback/deep-link callback handler, credential persistence (`0600`), token auto-refresh, and subscription status endpoint (`/api/auth/*`).
   - `agent_runner/mod.rs`: Subprocess manager that verifies active subscription login, validates attached file paths (supporting workspace paths + cached Android `content://` URI imports), executes `agy` with `--model` and attached files, and streams output over WebSocket (`/ws/agent/:run_id`).
2. **Phase 2 — Server, POSIX FileSystem, Watcher, PTY & Extension Host (`rust-core/src/`):**
   - `server/mod.rs`, `fs_provider/mod.rs`, `fs_provider/watcher.rs`, `pty/mod.rs`, `pty/ws_pty.rs`, `exthost/mod.rs`.
3. **Phase 3 — Agent Prompt Board UI & Mobile Bridge (`web-patches/`):**
   - `web-patches/agent-board.js` & `web-patches/agent-board.css` (injected into VS Code Web Workbench): Subscription login gate UI, `@` file autocomplete + universal `+ Attach File` picker bridge, Model Selector dropdown, streaming response renderer, and diff opener.
   - Update `web-patches/mobile-bridge.js` and `scripts/fetch-vscode-web.sh` to bundle the Agent Prompt Board and `agy` CLI runtime.
4. **Phase 4 — Kotlin Android Host, Custom Tabs OAuth & Document Picker (`android/app/src/main/`):**
   - `MainActivity.kt`, `AuthManager.kt` (`CustomTabsIntent` + `EncryptedSharedPreferences` + deep-link `codedroid://auth/callback`), `FilePickerBridge.kt` (`OpenDocument("*/*")` copying selected external files into `$TMPDIR/attachments/` so `agy` can read any Android file), `EngineService.kt`, `StorageHelper.kt`, `NativeBridge.kt`, and updated `AndroidManifest.xml` / `app/build.gradle.kts`.

Begin immediately with **Phase 1**. Output complete, production-ready files with zero placeholders.
