# MangoDisk — Android Edition

<p align="center">
  <img alt="Android supported" src="https://img.shields.io/badge/Android-supported-3ddc84?logo=android&logoColor=white">
  <img alt="Rust core" src="https://img.shields.io/badge/core-Rust-b7410e?logo=rust&logoColor=white">
  <img alt="Tauri 2" src="https://img.shields.io/badge/Tauri-2-24c8db?logo=tauri&logoColor=white">
</p>

**MangoDisk for Android** is a real, working disk cleaner for Android phones —
not a UI shell. It scans shared storage and cleans what you approve, with a
live progress view and a per-category report at the end.

## What it cleans

- **Temp files** — leftover temporary files across shared storage
- **Logs** — stale log files
- **Caches** — app and web caches on shared storage
- **Empty directories** — left-behind empty folders
- **Large files (200 MB+)** — find and review the biggest space hogs
- **App cache** — clear your own app's cache in one tap

Everything runs on-device under your explicit All-Files-Access permission;
nothing is uploaded anywhere. You review categories before deleting, and the
clean report shows exactly what was removed.

## Install

1. Grab the APK from the [latest all-platforms release](../../releases/tag/mangodisk-latest) (`MangoDisk-<version>-android-universal.apk`).
2. Allow "Install unknown apps" for your browser/file manager.
3. Launch MangoDisk and grant **All files access** when prompted.

Built from the upstream Tauri 2 app with a Rust cleaning engine
(`mobile_cleaner.rs`) and a small Android bridge (`MangoDiskBridge`) for the
All-Files-Access flow.

## Credits

This fork is built on top of **[MangoDisk by harry0703](https://github.com/harry0703/MangoDisk)** —
all credit for the original MangoDisk concept, desktop app (macOS / Windows /
Linux), and design goes to the original author. This repository only adds the
Android packaging and the mobile cleaning engine.

## Notes

- The APK is debug-signed for personal install; it is not Play-Store signed.
- On Android 11+ other apps' `Android/data` folders are kernel-locked; the
  cleaner works on shared storage and its own cache (by platform design).
- The original desktop app lives at the upstream repository above.

## v1.2.0 — new Android features
- **Analyze**: storage by type, biggest folders, biggest files (with delete).
- **Duplicates**: size → sample → full-content verification; oldest copy always kept.
- **Apps**: list installed apps, search/sort, uninstall via the system confirmation screen.
- **History**: log of cleans, duplicate removals and uninstalls (stored only on the device).
- Compatibility: Android 7+ (minSdk 24), arm64 + armv7 universal APK (Redmi A3, Redmi Note 10 / MIUI & HyperOS, and other brands). Android 7–10 use the classic storage permission; Android 11+ uses All-files access.

## v1.3.0 — closer to the desktop app
- **Deep Clean** gains three desktop categories: **App installers** (downloaded .apk/.apks/.xapk files), **Developer build folders** (node_modules, \_\_pycache\_\_, .gradle … rebuildable) and **AI models** (.gguf, .safetensors, .onnx, .tflite). Installers are pre-selected; the other two are review-first.
- **System** tab: live memory usage (used / available / total), swap, CPU cores and uptime — the Android counterpart of the desktop Resource Usage panel.
- Not possible on Android by platform design (desktop-only): startup items, system optimization/maintenance, and other apps' private caches.
- Every build on this branch now publishes a GitHub Release automatically.

## iPhone / iPad (iOS 16+)
`MangoDisk-<version>-iOS.ipa` on the [Releases](../../releases?q=ios) page — an unsigned IPA, the usual way open-source iOS apps ship on GitHub. Install it with [AltStore](https://altstore.io) or [Sideloadly](https://sideloadly.io) and your Apple ID (free IDs refresh every 7 days; AltStore does it for you).

iOS sandboxes every app, so no iPhone app can clean other apps' caches. MangoDisk for iOS does what iOS allows: storage overview, **photo-library cleanup** (large videos, screenshots, exact duplicate photos/videos — the oldest copy is kept and deletions go to Recently Deleted), its own cache, and a local history. Source: [`ios/`](ios).

## macOS
The desktop app itself (from `main`) is built for macOS (universal, Apple Silicon + Intel) and published as `macos-v<version>` on the [Releases](../../releases?q=macos) page. It is ad-hoc signed, not notarized: first launch is right-click › Open › Open.
