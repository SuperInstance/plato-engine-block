# Changelog

## 0.2.0

Release date: see crates.io.

### Fixed
- The crate compiles again, including the `server` and no_std builds.
- A missing or non-finite reading is a breach. It is sent as `null`. `alarm list` says `unknown`.
- A breach during cooldown shows as active and is announced if it lasts.
- `alarm set` no longer acknowledges a rule it does not add.
- Actuators reject NaN and infinite values.
- Replies are valid JSON for odd names and commands.
- The server ticks at `tick_hz`, sends only to subscribed clients, keeps half-received lines, and limits line length.
- A history capacity of 0 no longer panics. Unread alarm names are capped at 1000.

### Changed
- The server needs `PLATO_ENGINE_TOKEN` for any address but this machine. New `run_server_with_token`.
- The server ticks by itself, so history grows without `tick` commands.
