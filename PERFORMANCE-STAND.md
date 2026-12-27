# Diddy schneller machen: Stand vom 27.12.2026, 15:00 UTC

Alles ist gestoppt, nichts läuft mehr. Dieser Branch (`perf/stand`) enthält nur diese Datei und die Messskripte in `scripts/bench/`. Er ist nicht zum Mergen gedacht.

Kurz: acht Änderungen sind auf `main` (bis `aaa6b04`), drei PRs sind offen, der Rest liegt als Branch `perf/*` ohne PR.

**Zuerst weitermachen mit:** `perf/small-films`. Das ist der größte gemessene Gewinn, der noch nicht drin ist.

## Messaufbau hinter allen Zahlen

4 Linux-Kerne, Software-Renderer (llvmpipe), Release ohne LTO, tuwunel lokal, 200 Räume. Vergleich immer mit `217c760`. Wo es ums Netz geht, liegen 60 ms zwischen App und Server. Nichts wurde auf einer echten Grafikkarte, auf macOS, Windows, einem Handy oder im Browser gemessen.

## Auf main

| PR | Was | Vorher | Nachher |
| --- | --- | --- | --- |
| #1181 | Sprung zu einer der neuesten Nachrichten in einem anderen Raum | 179 ms | 36 ms |
| #1177 | Inbox, erste Seite | 127 ms | 64 ms |
| #1177 | Medienliste eines Raums | 127 ms | 65 ms |
| #1173 | 30 fehlende Schlüssel aus dem Backup | 1,9 s | 0,3 s |
| #1178 | 61 Tasten im Thread, Zeichnen gesamt | 159 ms | 100 ms |
| #1172 | 12 Nachrichten in anderen Räumen, Zeichnen gesamt | 85 ms | 67 ms |
| #1179 | 6 Bei- und Austritte bei 3.047 Mitgliedern, Arbeit neben dem Zeichnen | 46 ms | 18 ms |
| #1170 | Linkkarten warten nicht mehr auf tote Links | | nicht gemessen |
| #1169 | Windows-Start nach einem Absturz, bis zu 2 s weniger | | nicht gemessen, folgt aus dem Code |

Stand der Prüfungen für `aaa6b04`: Clippy und alle Tests lokal auf Linux grün. Der CI-Lauf von `main` für diesen Stand war noch nicht fertig. Für `19b2230` (#1178) war Windows grün, macOS lief noch. Davor brach macOS auf `main` mehrmals ab, weil GitHub keinen freien Rechner hatte.

## Offene PRs

`main` ist seit `0a64ff7` rot, und es gibt keine Nightlies: cargo-deny meldet RUSTSEC-2026-0724 (zbus 5, erst ab 6.9 behoben, mehrere Abhängigkeiten brauchen noch 5). Der Check läuft auch in PRs, die Abhängigkeiten oder `vendor/` ändern.

| PR | Branch | Was | Stand |
| --- | --- | --- | --- |
| #1174 | `perf/zbus-advisory` | Ausnahme für genau diese Warnung in `deny.toml` | CI grün. **Entscheidung: warten, nicht mergen.** |
| #1171 | `perf/start-linux` | Fenster unter Linux: erstes Bild 136 → 56 ms | gebaut, getestet, gemessen. Rot nur durch zbus und einen fehlenden macOS-Rechner |
| #1176 | `perf/line-layouts` | Textzeilen behalten: Raumwechsel 39 → 34 ms, Zeichnen 258 → 215 ms, p95 9,6 → 6,5 ms | gebaut, getestet, gemessen. Rot durch zbus |

Beim Zusammenführen von #1171 und #1176 gibt es Konflikte in `cosmic_text_system.rs` und `gpui_renderer_wgpu.rs`: die `new`-Funktionen aus #1171 nehmen, dazu `kept_lines: Recent::new(KEPT_LINES / 2)` und `self.kept_lines.clear()` vor `load_fonts`.

## Branches ohne PR: gebaut und gemessen

| Branch | Was | Ergebnis | Stand |
| --- | --- | --- | --- |
| `perf/small-films` | Bewegte Avatare in einer eigenen Ebene statt mit der ganzen Liste zeichnen | Leerlauf mit neun GIFs 664 → 239 ms Zeichnen, offene Mitgliederliste 450 → 108 ms | Nur Messbau. **Kein Clippy, keine Tests.** Konflikt mit `main` in `member_panel.rs`. Vor dem Mergen ansehen: Ränder, Statuspunkte, Nameplates, Messenger-Layout, schmales Fenster |
| `perf/store-keys` | Schlüssel der vier Datenbanken mit 1.000 statt 200.000 PBKDF2-Runden neu ablegen | Raumliste beim Start etwa 220 → 194 ms, streut stark | Getestet. Ein Build von `217c760` öffnet die Daten danach. Schreibt Schlüsselzeilen in Nutzerdaten um und ändert Abhängigkeiten (zbus). Entscheidung offen |
| `perf/kept-rows` | Zeilen beim Zurückwechseln behalten | kein Gewinn | Getestet, verworfen |
| `perf/mentions` | @-Vorschläge in großen Räumen | kein klarer Gewinn | Getestet, verworfen |
| `perf/moving-pictures` | Bewegte Bilder im gemeinsamen Takt | kein Gewinn | Getestet, ersetzt durch `small-films` |
| `perf/profile-loads` | Profile laden, ohne auf Leute ohne Profil zu warten | im Aufbau nicht sichtbar, bräuchte Räume mit Diddy-Optionen | Getestet, nicht eingereicht |

## Branches ohne PR: nur im Verbund mit anderen gebaut und getestet, hier nicht messbar

- `perf/web-dispatcher`, `perf/web-loading`: Browser-Client. Nur Clippy für wasm32, nie im Browser ausprobiert.
- `perf/phone-press`: nur auf dem Handy wirksam.
- `perf/read-receipts`: Ungelesen-Zahl verschwindet früher, aber auch die Linie „New Messages“ etwa 0,8 s früher. Sichtbar, Entscheidung offen.
- `perf/sync-stop`: 100 ms beim Aufwachen und Abmelden. Verworfen, zu klein für das Risiko.
- `perf/hover-first`: Raum unter dem Zeiger zuerst laden. Verworfen, kaum Gewinn.

## Branches der dritten Runde: nur geschrieben

**Nie kompiliert, nie getestet, nie gemessen.** Basis `a0569a5`. Vor jedem Einsatz: Clippy (auch wasm32), alle Tests und bei neuen Specs `cargo xtask plant-bugs`. Die Gewinne sind Schätzungen aus dem Code. „RT“ heißt Anfrage hin und zurück.

| Branch | Was | Erwartet | Worauf achten |
| --- | --- | --- | --- |
| `perf/net-back` | Nach Netzrückkehr Ungesendetes, Bilder und Räume sofort neu versuchen | 2 s früher | Behebt auch einen Fehler: ein offener Thread lädt nach einem Abbruch nie neu, weil `AppState::apply` das Ereignis `Sync(Running)` nicht weitergibt |
| `perf/dead-poll` | Tote Verbindung selbst bemerken, nach dem Aufwachen jede Sekunde anklopfen | 40 bis 50 s statt bis 60 s oder nie (Browser), nach dem Aufwachen etwa 1 s | Fehlalarme prüfen: 30 min Leerlauf, Räume wechseln |
| `perf/start-order` | Raumliste lesen, während der Rest der Sitzung startet | 15 bis 25 ms | Vier Commits, nur zusammen messbar |
| `perf/picture-store` | Bilder zeigen, bevor sie gespeichert sind | auf schneller Platte wenig | `fd91ac2` schließt beim Abmelden die Datenbanken, bevor sie gelöscht werden: wahrscheinlich ein echter Windows-Fehler, für sich allein sinnvoll |
| `perf/picture-ahead` | Bilder eine Seite im Voraus laden, sichtbare zuerst | weniger Platzhalter beim Scrollen | Speicher am Handy |
| `perf/picture-memory` | Bildspeicher passend zur Bildschirmschärfe, Avatar in anderer Größe als Ersatz, eigenes Bild bleibt nach dem Hochladen, Nachbarbilder im Betrachter | kein erneutes Verwischen | Konflikt mit `main`. Bis 72 MB mehr bei 2x |
| `perf/picture-send` | Bildschirmfotos mit JPEG-Vorschau, Foto schon beim Ablegen vorbereiten | Vorschau halb so groß, Foto sofort im Chat | |
| `perf/emoji-picker` | Emojis im Leerlauf vorzeichnen | das 28-ms-Bild beim Öffnen fällt weg | Kategorie-Sprünge bleiben langsam |
| `perf/joins-account` | Anmelden und eigenes Profil mit weniger Anfragen nacheinander | Anmeldeseite 5 → 3 RT, Passwort 3 → 2, Browser-Anmeldung 5 → 2, Profil etwa 10 → 5 | |
| `perf/joins-rooms` | Chat starten, Space beitreten, Massenlöschen, Emoji-Upload, Einladungen, Mitglieder in den Raumeinstellungen | meist ein Viertel der Wartezeit | `e854b4a`: bei Moderation kann die Reihenfolge im Verlauf abweichen, Entscheidung offen |

## Liste der übrigen Stellen, noch ohne Code

Nur gelesen, nicht gemessen. SDK = matrix-rust-sdk `b57870d`.

1. **Alte Threads öffnen:** das SDK wartet beim ersten Öffnen fest 3 s auf ein Token (`event_cache/caches/pagination.rs:221`, `thread/pagination.rs:146`). Geht nur mit einem SDK-Patch oder einem PR dort.
2. **Verschlüsselte Nachrichten nach dem Start:** `/keys/query` für alle bekannten Leute, bevor die neuen Schlüssel verarbeitet werden (`encryption_sync_service.rs:88`, SDK).
3. **Aufholen nach einem Tag:** etwa drei `fsync` je geändertem Raum nacheinander. `Synchronous::Normal` hilft, kann nach einem Stromausfall aber Lücken ohne Hinweis lassen und bräuchte eine Absicherung.
4. **Große Konten:** Raumliste in Schritten von 100 nacheinander (`room_list_service/state.rs:194`, SDK).
5. **Räume anklicken während des Aufholens** bricht die laufende Antwort ab (`timelines.rs`, etwa Zeile 653).
6. **Abgelaufene Sync-Sitzung** wird mindestens 2 s als „Connection lost“ gezeigt (`sync_state.rs`).
7. **Nach dem Start ist kein Raum offen.** Den letzten zu öffnen wäre eine sichtbare Änderung.
8. **Stores öffnen** räumt jedes Mal erst auf (`matrix-sdk-sqlite/src/utils.rs:163`).
9. **GIFs** zeigen erst etwas, wenn die ganze Datei da ist (`media_message.rs`, etwa Zeile 307).
10. **Sprachnachrichten und Videos** laden erst beim Klick (`track_player.rs:416`, `video_player.rs:498`).
11. **Jedes GIF- oder Videobild** zeichnet die ganze Nachrichtenliste neu (`animations.rs`, etwa Zeile 585).
12. **Eigene Emojis und Sticker** werden je zweimal geladen (`images.rs`, etwa Zeile 114).
13. **Browser:** Bilder werden auf dem einzigen Thread dekodiert (`diddy-ui/src/lib.rs`, etwa Zeile 60).
14. **Anruf beitreten:** OpenID-Token und Transportliste ließen sich früher holen (1 bis 3 RT).
15. **DM-Einladung annehmen:** 3 RT nacheinander (`service/membership.rs`, etwa Zeile 57).
16. **Emoji-Auswahl:** etwa 100 Zellen mit je drei Mausbereichen, eine Zeile als ein Element wäre leichter (`emoji/picker.rs`, etwa Zeile 749).

## Messen

Die Skripte in `scripts/bench/` stammen aus einer Sandbox. Der feste Pfad `/home/claude/work` und die Pfade zu tuwunel müssen angepasst werden.

1. `overlay.py <checkout>` baut Messbefehle in die Testfernsteuerung ein (nur im Messbau, nie committen).
2. `bench-build.sh <commit> <name>` baut `diddy-<name>` ohne LTO.
3. `hs-start.sh` startet tuwunel auf Port 8110 und davor `delay.py` auf 8108, das die Verzögerung aus `/tmp/rtt` (ms) einfügt und alle Anfragen nach `/tmp/proxy.log` schreibt.
4. `seed.py 200 …` und `seed2.py` füllen den Server, `huge.py` legt den Raum mit 3.000 Leuten an.
5. `measure.sh <phase>:<name>`, `rep.sh <n> …` für Wiederholungen, `cmp.py <phase> <a> <b>` zum Vergleichen. Phasen: `startup`, `rooms`, `roomsc` (ohne Bewegung), `interact`, `net`, `calm`, `hugeb`, `more`. Einzeln: `scen.py`, `jump2.py`, `light.py`.

Fallen: Nichts darf nebenher bauen. Bewegte Avatare überdecken kleine Effekte, dafür gibt es `roomsc` und `calm`. Die erste `net`-Messung nach einem Serverstart ist zu langsam, den Vergleichsstand also am Ende noch einmal messen.
