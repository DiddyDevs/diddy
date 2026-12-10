# Reference screenshots of the previous client

[Lndr2501/diddy](https://github.com/Lndr2501/diddy), web build in Playwright Chromium against a local tuwunel (`chat-*` come from the old repo's own `docs/screenshots`, scaled to 50 %).
Exact values (colours, sizes, radii, fonts) come from its source: `cinny/src/colors.css.ts`, `cinny/src/index.css` (`--diddy-*` tokens), computed styles of the running client, icons from `cinny/src/app/plugins/diddyIcons.tsx` via `docs/reference/tools/gen-icons.mjs`.

To rebuild: in the old repo `cd cinny && cp ../config.json . && npm install && npm run build`, serve `dist` (`npx vite preview`), and inject a session into `localStorage` (`cinny_access_token`, `cinny_device_id`, `cinny_user_id`, `cinny_hs_base_url`; `settings` with `themeId`, `syncSettings: false` and `isPeopleDrawer: false`, because the members drawer crashes against tuwunel with React error 185).
