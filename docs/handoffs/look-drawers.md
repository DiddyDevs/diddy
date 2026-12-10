# Room drawers and chrome handoff

Part of [#45, section 4](https://github.com/DiddyDevs/diddy/issues/45). This draft records the work to start from current main.

- Start with `views/workspace/membership.rs`, `views/member_panel.rs`, `views/thread_panel.rs` and the room header. Keep the existing timeline and receipt behavior when changing how a drawer opens, closes and restores focus.
- Match member filtering, sorting, presence groups and badges. Use the old client's source and its reference images for the members drawer when the local test homeserver cannot render it.
- Match the thread drawer, pinned messages menu, room intro, tombstone, and invite view. Coordinate unread markers with #26, profile-card badges with #11, and the room call bar with the calls draft.
- Check keyboard focus, resize, an empty drawer and both themes. Try the invite and tombstone states with a second Matrix account. Attach comparison screenshots to the PR.

Reference screenshots are in [docs/reference/old-client](../reference/old-client/README.md).
