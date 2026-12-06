# After Dark – WhatsApp Chat Reader 🔥 (written in Rust)

Open an exported WhatsApp chat `.zip` and read it in a bold, dark, premium UI (18+ theme).
Everything runs on your device — nothing is uploaded.

**The whole app is Rust** (`src/`): chat parser, ZIP reading, saved-chat storage (IndexedDB),
resume/progress tracking, and all UI rendering. It compiles to WebAssembly (`wasm-bindgen` + `web-sys`);
`index.html` only holds static markup/CSS and a 5-line loader. The Android APK wraps it with Capacitor.

## Features
- Saves your ZIP on the device, so the app reopens straight into your chat (no re-upload)
- Remembers how far you read and resumes from the same message
- A newer export with the same name (e.g. `... (1).zip`) continues where you stopped
- Reading stats: progress %, times opened, first/last opened
- Images, voice notes and video play inline (decoded lazily, fast on big chats)
- Dark "Velvet" and light "Blush" themes, 18+ age gate
- Installable web app (PWA) and Android APK

## Build
```
cargo test --lib                                   # parser unit tests
wasm-pack build --target web --release --out-dir www/pkg --no-typescript
```
GitHub Actions does the full build (wasm → Capacitor → APK) on every push and publishes the APK to **Releases**.

MIT License
