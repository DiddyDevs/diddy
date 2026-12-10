# Threads: old client and Diddy

The previous client (Lndr2501/diddy, JS backend) has no thread list and no
per-thread unread markers: it shows thread replies inline in the room with a
"Thread" chip above them (`old-light.png`, `old-dark.png`). Its thread drawer
exists only with the Rust backend, where it is 400 px wide with the same page
header as the room. So the thread list and the markers follow the old client's
rules and chrome (one badge rule: mentions loud in the accent colour, plain
counts soft grey; drawer header as tall as the room header; 400 px drawer),
rather than copying a layout that does not exist.

New: `new-light-list.png`, `new-dark-list.png` (thread list with unread
markers), `new-light-thread.png` (an open thread; its marker is gone).
`encrypted-before.png` / `encrypted-after.png`: in an encrypted room, two
unread replies show on the thread marker and the room badge; after the thread
is read both are gone.

Taken headless against a local tuwunel with two throwaway accounts.
