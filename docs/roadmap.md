# Roadmap

Feature reference: the [previous client](https://github.com/Lndr2501/diddy).

## 1. Foundations

- [x] Workspace, crates, CI on Linux, macOS and Windows
- [x] Password login, persisted session, logout
- [x] Sync (`SyncService`), room list with unread counts
- [x] Send text (Markdown)
- [ ] Timeline (`matrix_sdk_ui::timeline::Timeline`, virtual list, back-pagination)
- [ ] Read receipts, typing notifications

## 2. Everyday use

- [x] E2EE: device verification (emoji/QR), recovery key, key backup
- [x] Spaces in the sidebar, direct messages
- [ ] Replies, edits, redactions, reactions, threads
- [ ] Images, files, avatars, media cache
- [x] System notifications, badge and tray
- [ ] Settings, themes, translations
- [ ] OIDC login, registration
- [ ] Tokens and store passphrase in the OS keychain

## 3. Diddy features

- [ ] Voice and video calls (MatrixRTC/LiveKit), screen sharing
- [ ] Profiles (name colours, banners, badges), presence including Do Not Disturb
- [ ] Voice messages, polls, saved messages, message retention
- [ ] Plugins, soundboard, app sounds

## 4. Distribution

- [ ] Linux: AppImage, .deb/.rpm, Flatpak, Nix
- [ ] macOS: signed and notarised .app/.dmg
- [ ] Windows: signed installer
- [ ] Auto-update
