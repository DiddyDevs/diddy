# Reference screenshots of the previous client

Diddy must look 1:1 like the previous client ([Lndr2501/diddy](https://github.com/Lndr2501/diddy),
Cinny-based): take exact values from its source and compare with these screenshots (tracking issue #45).

| File | What | Origin |
|---|---|---|
| `home-light.png`, `home-dark.png` | Home with room list, DMs, user panel, space rail (1280x800) | web build of the old client in Playwright Chromium against a local tuwunel, theme `light-theme` / `dark-theme` |
| `room-light.png`, `room-dark.png` | Room "studio-chat" with replies, reactions, formatting, threads, member list closed (1280x800) | same web build; the members drawer is closed because it crashes in the web build against tuwunel (React error 185 in `MembersDrawer`) |
| `chat-light.png`, `chat-dark.png` | Room with replies, reactions, image, member list (1280x900) | `docs/screenshots/chat-*.png` of the old repo (its own Playwright run, example data), scaled to 50 % |

Where the values come from:

- Colours: folds `Light`/`Dark` themes as customised in `cinny/src/colors.css.ts` and `cinny/src/index.css`
  (`--diddy-*` tokens). Computed values were dumped from the running web build (folds tokens by name).
- Sizes, radii, spacing, font sizes: computed styles of the running old client (`getComputedStyle`), see the PR descriptions.
- Font: Inter (SIL OFL 1.1) on Linux and Windows, the system font on macOS. Icons: the old client's own icon set
  (`cinny/src/app/plugins/diddyIcons.tsx`), converted by `docs/reference/tools/gen-icons.mjs`.

How to rebuild the reference locally: clone the old repo, `cd cinny && cp ../config.json . && npm install && npm run build`,
serve `dist` (`npx vite preview`), start a throwaway homeserver, and log in with a session injected into `localStorage`
(`cinny_access_token`, `cinny_device_id`, `cinny_user_id`, `cinny_hs_base_url`; `settings` with `themeId` and
`syncSettings: false`). Known problem on tuwunel: opening the members drawer in the web build ends in React error 185 (maximum update depth in
`MemberRowViewBase`), so set `isPeopleDrawer: false` in `settings`; the member list reference is the old repo's own screenshot
(`chat-*.png`).
