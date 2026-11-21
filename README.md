# horizon-mod-e4mc

Exact 1:1 Rust port of [e4mc](https://github.com/vgskye/e4mc-minecraft-architectury)
(v1.0.0, MIT, vgskye), built on the Horizon mod API. The relay's control protocol is
1:1 with quiclime (MIT OR Apache-2.0, vgskye), which carries its own licence files in
this package.

## What maps where

| upstream | port |
|---|---|
| `QuiclimeSession.java` | `src/session.rs` |
| quiclime `src/proto.rs` + `ControlMessageCodec` varint framing | `src/proto.rs` |
| `Config.java` | `src/config.rs` |
| `Doctor.java` | `src/doctor.rs` |
| `E4mcClient.java` (lifecycle, commands, chat mirror) | `src/lib.rs` |

## The mod API wiring

- Settings: `hide_domain_in_chat`, `use_broker`, `host_enabled`, `use_whitelist`,
  same defaults as the original's TOML; the broker URL, relay host/port, local
  target and dialtone entries stay in `config/e4mc/config.json`.
- Lifecycle: `server_about_to_start` starts the session on an integrated (LAN)
  server; `server_stopped` stops it.
- Commands: `/e4mc stop`, `/e4mc doctor`, `/e4mc restart`, `/e4mc conninfo
  <player>` on the server command hooks, feedback texts from the original's lang
  file.

## Seams

- The in-chat domain-assigned message (click-to-copy, click-to-stop) has no surface
  from the session thread; the domain lands in the game log instead.
- The dialtone (Iroh peer-to-peer) transport, its sidecar ticket flow and
  `/e4mc conninfo`'s dialtone diagnostics are unported; conninfo answers with a
  failure note.
- `/e4mc doctor` runs synchronously in the command instead of on the original's
  daemon thread.

## Licence

MIT for the e4mc port (see `LICENSE`, the original's text); quiclime is MIT OR
Apache-2.0 and ships as `LICENSE-QUICLIME-MIT` and `LICENSE-QUICLIME-APACHE`.
Upstream: https://github.com/vgskye/e4mc-minecraft-architectury
