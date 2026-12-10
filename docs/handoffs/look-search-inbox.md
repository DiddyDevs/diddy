# Message search and inbox handoff

Part of [#45, section 9](https://github.com/DiddyDevs/diddy/issues/45). This draft records the work to start from current main.

- Start with the workspace page routing and sidebar. Connect the message search page and Ctrl+K picker to their corresponding actions. Use `Core::search_messages` (#61) for message results, including pagination and the encrypted-room limitation.
- Add the Invites, Notifications (All / Mentions) and Saved tabs. Use the existing invites, `Core::notifications_feed` and `Core::saved_messages`. Add save and unsave actions where timeline messages are rendered, and carry the room and event IDs when opening results.
- Test empty results, subsequent pages, stale asynchronous responses, save/unsave after restart, and navigation to a result in another room. Compare both themes and keyboard behavior. Explore and the space lobby are already on main via #52 and #59.

Reference screenshots are in [docs/reference/old-client](../reference/old-client/README.md).
