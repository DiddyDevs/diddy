# Room and space settings handoff

Part of [#45, section 7](https://github.com/DiddyDevs/diddy/issues/45). This draft records the work to start from current main.

- Start with `views/room_settings.rs`, `views/room_menu.rs` and the lobby entry point in `views/lobby.rs`. Keep the selected room or space and its permissions attached to the dialog during edits.
- Bring over the old client's General, Permissions and Media pages, plus member and ban management. Reuse existing room mutations for General and Security. Wire missing operations to a Core stub with a tracked backend issue and server or permission errors visible in the UI.
- Give space settings their own hierarchy controls. Reuse #59 for reading the hierarchy. Track adding, creating or reordering children separately where the backend is missing.
- Compare the room and space dialogs in light and dark themes. Exercise the same controls as a regular member and as an administrator. Coordinate the call permission control with #37 and the global settings components with the settings draft.

Reference screenshots are in [docs/reference/old-client](../reference/old-client/README.md).
