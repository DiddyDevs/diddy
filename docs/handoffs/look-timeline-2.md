# Timeline message bodies and navigation handoff

Part of [#45, section 2](https://github.com/DiddyDevs/diddy/issues/45). This draft records the work to start from current main.

- Start in `views/timeline.rs`, `views/media_message.rs`, `timeline_model.rs` and `views/message_actions.rs`. Preserve the grouping and virtual list behavior from #53.
- Match image, video, audio, file, voice, sticker, location and poll bodies as their data is available. Cover links and previews, membership and state events, encrypted and redacted events. Use the existing media loading and cache paths. The #62 Ogg/Opus sender can supply clips for playback tests.
- Match the typing line, stacked read receipts, jump-to-latest, unread marker and thread summary. Keep per-thread unread behavior coordinated with #26 and layout preferences with the settings draft.
- Check both themes, narrow windows, pagination, a new message arriving while scrolled up, and loading or unavailable media. Attach screenshots and track missing backend functions separately.

Reference screenshots are in [docs/reference/old-client](../reference/old-client/README.md).
