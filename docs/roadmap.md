# Roadmap

Feature reference: the [previous client](https://github.com/Lndr2501/diddy).

## 1. Foundations

- [x] Workspace, crates, CI on Linux, macOS and Windows
- [x] Password login, persisted session, logout
- [x] Sync (`SyncService`), room list with unread counts
- [x] Send text (Markdown)
- [x] Timeline (`matrix_sdk_ui::timeline::Timeline`, virtual list, back-pagination)
- [x] Read receipts, typing notifications

## 2. Everyday use

- [x] E2EE: device verification (emoji/QR), recovery key, key backup
- [x] Spaces in the sidebar, direct messages
- [x] Replies, edits, redactions, reactions, threads
- [x] Per-thread unread markers and a thread list
- [x] Images, files, avatars, media cache
- [x] System notifications, badge and tray
- [ ] Settings, themes, translations
- [x] OIDC login, registration
- [x] Tokens and store passphrase in the OS keychain

## 3. Diddy features

- [ ] Voice and video calls (MatrixRTC/LiveKit), screen sharing
- [ ] Profiles (name colours, banners, badges), presence including Do Not Disturb
- [ ] Voice messages, polls, saved messages, message retention
- [ ] Plugins, soundboard, app sounds

## 4. Distribution

- [x] Linux: AppImage, .deb/.rpm, Flatpak, Nix
- [ ] macOS: signed and notarised .app/.dmg
- [ ] Windows: signed installer
- [x] Auto-update
