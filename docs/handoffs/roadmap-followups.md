# Roadmap follow-up handoff

This draft records the unstarted items around the interrupted roadmap work. Use the linked issues for acceptance criteria and ownership. Open a focused issue for any untracked item when starting it.

| Work | Starting point |
| --- | --- |
| Sign-in and onboarding, dialogs and popovers | #45 sections 5 and 8. Start with the open onboarding, loading and dialog states. Password reset and connection management already have backend support through #66 and #68. |
| Background sync for inactive accounts | #67. Start with the account registry and Core switch in `service/accounts.rs`. Keep per-account unread totals, notifications and alerts keyed to the emitting account. Test switching and notification click-through with two accounts. |
| Call reliability and interoperability | #37 and #38, alongside #21 and the existing draft #24. Verify permission behavior in a default room and roster removal after an abrupt disconnect. Coordinate the membership format before implementing format-dependent changes. |
| Settings backends | #74–#86. Match issue signatures to the settings draft's Core stubs. Start independent implementations only after checking for overlap with #7, #8 and #11. |
| Call UI backends | #87–#90. Match issue signatures to the calls draft's Core stubs. The companion issue depends on a phone-side client. |
| Polls and retention | See [the roadmap](../roadmap.md). Define Matrix event interop and retention behavior in separate issues. |
| Installer signing | See [release documentation](../RELEASING.md). macOS needs signing and notarization. Windows needs installer signing. The release workflow already has conditional signing steps. Verify with the appropriate credentials in the release environment. |

Existing drafts already carry the work on soundboard (#7), plugins (#8), licenses (#9), profiles (#11), Element interoperability (#24), thread unread markers (#26), Nix dependencies (#70) and the composer (#71).
