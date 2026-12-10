# SukiCode (CodeDroid) — 1:1 VS Code OSS + Native Antigravity CLI (`agy`) for Android

Aplikasi Android (`.apk`) yang menghadirkan **Visual Studio Code OSS 1:1** di atas **Rust Core (`libvscore.so`)** yang ringan (memakai Android System WebView, tanpa Chromium bawaan), dilengkapi **Antigravity CLI (`agy`) native di dalam sandbox Android**, **login langsung akun Google langganan via Chrome Custom Tabs**, **Agent Prompt Board 1:1 Antigravity IDE**, serta panel **View Usage (`Models & Quota`)**.

---

## Download & Pasang Langsung (GitHub Releases)

Buka tab **[Releases](../../releases/latest)** dan unduh APK sesuai perangkat:
- **`SukiCode-arm64.apk`** — untuk **HP Android ARM64** (Android 8.0+ / API 26+).
- **`SukiCode-x86_64-bluestacks.apk`** — untuk **Emulator x86_64** (BlueStacks 5 / AVD x86_64).

---

## Fitur Utama

1. **1:1 VS Code OSS Workbench + Rust Core (`libvscore.so`)**
   - Bundled OpenVSCode Server Web Workbench terkompresi Brotli dengan **Open VSX Marketplace** (`.vsix` full support).
   - Server lokal `tokio` + `axum` di `127.0.0.1:<port>` berproteksi session token 256-bit constant-time (`subtle`).
   - Multi-session **Rust PTY Terminal** (`openpty` + `TIOCSWINSZ`) dan native Kotlin **Accessory Keybar** (`Agent`, `Esc`, `Tab`, `Ctrl`, `Alt`, panah, simbol kode).

2. **Native Antigravity CLI (`agy`) On-Device (Tanpa PC Bridge)**
   - Menggunakan binary resmi Google Antigravity CLI (`libagy.so`) yang dikemas patuh aturan **Android 10+ W^X / SELinux** (`jniLibs/<abi>/lib*.so` dengan `useLegacyPackaging = true`).
   - Login langsung lewat **Google OAuth + Chrome Custom Tabs** (melalui loopback auth & native `libxdgopen.so` helper) — seluruh pemakaian langsung memakai kuota akun langganan Anda.

3. **Agent Prompt Board 1:1 Antigravity IDE + View Usage (`Models & Quota`)**
   - Desain panel 1:1 Antigravity (empty state arch, header bersih, trajectory `Worked for Ns >`, kartu `Files Changed` + `Review`, bar sticky `Reject all` / `Accept all`).
   - **Universal File Attacher**: mention `@` workspace, `+ Attach File` dari Android Storage (`*/*`), serta chip konteks Active Selection & Terminal Output.
   - **Model & Thinking Level Selector** dinamis dari `agy models` tanpa label duplikat.
   - **View Usage (`Models & Quota`)**: tekan ikon Usage di header atau ketik `/usage` untuk melihat akun, tier langganan, sisa kredit, dan progress bar kuota per grup model.

---

## Build dari Source (Lokal / GitHub Actions)

Workflow CI/CD otomatis tersedia di [`.github/workflows/release.yml`](.github/workflows/release.yml): setiap push ke `main` atau tag `v*` akan menjalankan unit test Rust, mengompilasi `libvscore.so` + `libxdgopen.so` (`arm64-v8a` & `x86_64`), mengambil dependensi native Android & VS Code Web, menandatangani kedua APK, lalu menerbitkan **GitHub Release** secara otomatis.

### Build Lokal
```bash
# 1. Jalankan unit test Rust
cargo test --workspace

# 2. Cross-compile Rust core (ARM64 & x86_64)
cargo build --release --target aarch64-linux-android -p vscore --lib --bin xdgopen
cargo build --release --target x86_64-linux-android -p vscore --lib --bin xdgopen

# 3. Ambil Termux Android binaries + official Antigravity CLI (libagy.so)
node scripts/fetch-native-deps.mjs --abi all

# 4. Unduh, patch, & kompres Brotli VS Code Web Workbench
bash scripts/fetch-vscode-web.sh

# 5. Build APK via Gradle
cd android && ./gradlew assembleArm64Release assembleBluestacksRelease
```
