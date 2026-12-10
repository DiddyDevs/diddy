# Profiles: name colour, banner, bio, badges

Diddy shares profile customisation with the previous client
([Lndr2501/diddy](https://github.com/Lndr2501/diddy), Cinny fork). This client
uses **exactly the same events and JSON**, so both clients show the same
profiles. Paths below are in that repository.

MSC4133 extended profile fields are **not** used by the old client, so nothing
here depends on server support for them: servers without them work unchanged.

## Where the data lives

Defined in `cinny/src/app/plugins/diddy/types.ts:19-39` (event types) and
`optionsRoom.ts` (rooms).

A hidden **"Diddy Options" room** holds everything:

| Event type | Key | Meaning |
|---|---|---|
| `app.diddy.options` | state key `""` | marker, content `{"v":1}` (`optionsRoom.ts:createOptionsRoom`) |
| `app.diddy.profile` | state key = user id | that user's profile; only valid from that user |
| `app.diddy.badge` | state key = badge id | custom badge definition |
| `app.diddy.badge_award` | state key = `badgeId\|userId` | badge given to a user |

Rooms where members may not write state, and every encrypted room (state is
never encrypted), carry the same events as **normal events with the key in
`content["app.diddy.key"]`** ("message mode", `profiles.ts:writeDiddyData`,
`profiles.ts:ingestEvent`). State is used only in unencrypted rooms with the
marker where the state write is allowed (`profiles.ts:stateTransport`);
`M_FORBIDDEN` falls back to message mode.

A room counts as options room if it has the marker, or is named
"Diddy Options" (case-insensitive), or its topic contains `[diddy-options]`
(`optionsRoom.ts:connectMarkedRooms`).

The own profile is also copied to the **account data** event
`app.diddy.my_profile`: `{"v":1,"ts":<ms>,"profile":{...}}`
(`ownProfileBackup.ts`). The newest valid copy wins across all rooms and this
copy (`profilePick.ts:pickNewestProfile`); copies more than 10 minutes in the
future are ignored.

## Profile content (`DiddyProfile`, `types.ts:150-180`, validated by `sanitize.ts`)

```json
{
  "v": 1,
  "nameStyle": { "font": "serif", "color": "#ff00aa", "gradient": {"from":"#f00","to":"#00f","angle":90},
                 "effect": "glow", "bold": true, "italic": false },
  "card": { "from": "#112233", "to": "#445566", "angle": 90, "accent": "#ff00aa",
            "bannerMxc": "mxc://example.org/AbCd123", "bannerPos": {"x":50,"y":20,"zoom":1.5} },
  "status": "dnd",
  "shownBadges": ["g.star", "c.0w169j7w2jh.lq3x8f2k9a1b"],
  "bio": "hello there",
  "about": { "pronouns": "they/them", "location": "", "age": "30", "education": "", "work": "" },
  "interests": ["music"],
  "links": [{ "kind": "github", "url": "https://github.com/octocat" }],
  "activity": { "kind": "music", "text": "Daft Punk", "detail": "Discovery" },
  "clientVersion": "1.5.1",
  "nameplate": {}, "effect": {}, "frame": {}, "animatedAvatarMxc": "mxc://...", "cardLayout": {}
}
```

* Only `v: 1` profiles count. Colours: `#rgb`, `#rrggbb`, `#rrggbbaa`
  (`sanitize.ts:safeColor`, normalised to lowercase 6/8 digits). `mxc://`
  must match `^mxc://[A-Za-z0-9.\-:[\]]+/[A-Za-z0-9_-]+$`, max 512 chars
  (`safeMxc`). Bio max 160 characters. Max 4 `shownBadges`. `status` is one of
  `online idle dnd invisible`. Whole event content max 4096 characters
  (`profiles.ts:MAX_CONTENT_CHARS`).
* A gradient wins over the solid `color` (`types.ts:NameStyle`). This client
  draws plain text, so it uses the gradient's `from` colour.
* The **display name and avatar are the normal Matrix profile** (`avatar.ts`,
  #93); the old Diddy-only `animatedAvatarMxc` is read-only legacy.
* Keys this client does not edit (`nameplate`, `effect`, `frame`,
  `animatedAvatarMxc`, `cardLayout`) are carried over unchanged when the own
  profile is saved, so editing the colour never wipes them.
* `clientVersion` is stamped with this client's version on every write.
* The `status` is mirrored from the presence menu so the old client shows
  Do Not Disturb (`dnd.ts`; the old client additionally sends DND as presence
  `online` + status message `Do not disturb`).

## Badges (`trust.ts`, `profiles.ts:collectAwards/collectCustomBadges`)

* Global badges `g.*` ship with the app (`types.ts:GLOBAL_BADGES`, 40 entries);
  custom events can never redefine them.
* Award content: `{"by": "<giver>", "at": <ms>}`; an empty `{}` event from the
  giver or the recipient removes it. Per giver the newest event counts; `at`
  can only make an award older than its event.
* Custom ids are `c.<ownerTag>.<time><rand>` where `ownerTag` is the cyrb53
  hash of the creator's user id in base 36, 11 characters (`trust.ts:ownerTag`);
  only that creator may define them. Older ids: first writer wins.
* Badges are **read-only** in this client.

## How this client reads and writes

* Read (`crates/diddy-core/src/service/profiles.rs`): sliding sync does not
  deliver custom state events, so each options room is asked with one filtered
  `GET /rooms/{id}/messages` (`types`, `senders`), which covers state events,
  message mode and (via the SDK) encrypted rooms. Data from users who left the
  room is ignored. Cached 5 minutes per user (`profile.rs:ProfileCache`);
  invalidated on own writes or `Core::request_profile(user, force=true)`.
  At most four profiles load at once.
* The edit dialog reads with `Core::load_own_profile`, which fails instead of
  returning a partial profile: saving on top of one would delete the rest.
* Write: account data first, then every options room (state or message mode as
  above). Without any options room the profile exists only in the account data:
  other people cannot see it (the old client behaves the same).
* Format code and trust rules: `crates/diddy-core/src/profile.rs` (with tests
  built from samples of the old client; `owner_tags_match_the_old_client` uses
  values computed with the old `ownerTag`).

## In the UI

* **Sender names** in the timeline and thread panel use the profile colour,
  lightened or darkened until it reaches a 4.5:1 contrast. Without one, the
  old client's palette applies (`cinny/src/util/colorMXID.js`,
  `cinny/src/index.css:--mx-uc-1..8`), so people keep their colour. A profile is
  requested when the sender first scrolls into view.
* **Profile card** (click a sender, or "Profile" in the sidebar): banner (or
  the card colours), avatar, name, user ID, presence, badges, bio; "Message",
  "Copy user ID", and "Edit profile" on the own card. Sliding sync delivers no
  presence, so the card asks for it when it opens; Do Not Disturb of others
  comes from the `status` in their profile.
* **Edit profile**: display name, name colour (presets or hex), avatar, banner,
  bio.

## Limitations

* The `app.diddy.options` marker is not synced by sliding sync, so rooms are
  found by name/topic only (rooms created by the old client have both).
* No re-announce of message-mode data for members joining later (old client:
  `profiles.ts:announceProfile`), and no options room is created automatically.
* Name gradients, fonts, effects, nameplate, frame and effect layers are kept
  but not drawn. A gradient name shows in its first colour; picking a new colour
  replaces the gradient.
* Banners are drawn centred and still: the focal point/zoom (`bannerPos`) is
  ignored and GIF banners are not animated.
* The avatar cannot be removed, only replaced. Pronouns, links, interests and
  activity are kept but neither shown nor editable.
* Clicking a mention in a message does not open the card.
* The message list shows no presence dots, and an open card does not follow
  later presence changes.
