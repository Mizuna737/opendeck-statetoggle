# opendeck-statetoggle

Generic OpenDeck plugin that toggles between N states defined entirely in JSON
settings — no recompile needed. Ships with a mic-mute example but works for any
command-driven toggle.

## Requirements

- Rust toolchain (stable, edition 2024)
- OpenDeck v2.x running on Linux
- Whatever CLI tools your `readCommand`/`writeCommand` rely on (e.g. `pactl`)

## Build & Install

```sh
cd /home/max/Projects/opendeck-statetoggle
cargo build --release
./install.sh
```

`install.sh` copies the release binary and plugin bundle to
`~/.config/opendeck/plugins/`.

## Settings schema

Configure each button via the Property Inspector. The JSON stored per-instance:

```jsonc
{
  "readCommand": "pactl get-source-mute @DEFAULT_SOURCE@",
  "watch": { "type": "Subscribe", "command": "pactl subscribe", "triggers": ["source"] },
  "states": [
    {
      "matchValue": "Mute: no",
      "writeCommand": "pactl set-source-mute @DEFAULT_SOURCE@ 1",
      "iconPath": "~/.config/opendeck/icons/mic-on.png"
    },
    {
      "matchValue": "Mute: yes",
      "writeCommand": "pactl set-source-mute @DEFAULT_SOURCE@ 0",
      "iconPath": "~/.config/opendeck/icons/mic-off.png"
    }
  ]
}
```

### Fields

| Field | Description |
|-------|-------------|
| `readCommand` | Shell command whose stdout is used to resolve the current state. Each state's `matchValue` is tested as a substring of this output. |
| `watch` | How to detect external changes (see below). |
| `states[i].matchValue` | Substring that, when present in `readCommand` output, identifies this state. |
| `states[i].writeCommand` | **Shell command run when the key is pressed _while the button is in this state_.** For state 0 (unmuted), this should be the mute command; for state 1 (muted), the unmute command. |
| `states[i].iconPath` | Optional `~`-expanded path to a PNG icon. Falls back to the manifest slot image. |

### Watch modes

| `type` | Extra fields | Behaviour |
|--------|-------------|-----------|
| `Subscribe` | `command`, `triggers` | Spawns `command`, rescans on any output line containing a trigger string. Restarts on exit. |
| `Poll` | `intervalMs` | Re-reads `readCommand` on a fixed interval (minimum 100 ms). |
| `None` | — | No background task; icon only updates on key press. |

## How it works

- **`will_appear`** / **`did_receive_settings`**: registers the instance, spawns
  (or replaces) its watch task, resolves `readCommand`, and pushes the matching
  state + icon to the button. Whichever event fires first with valid settings
  starts the watcher.
- **`key_down`**: resolves the current state index via `readCommand`, then runs
  **that state's `writeCommand`** — i.e. "what to do when you press the key
  while in this state". State advancement is confirmed by the watch loop
  re-reading after the write; if `watch` is `None`, the plugin re-reads after
  100 ms and falls back to an optimistic push.
- **`will_disappear`**: removes the instance and aborts its watch task.
- Each action instance owns its own watch task keyed by instance UUID, so
  multiple buttons with different configs all work correctly.

## Logging

```sh
tail -f /tmp/statetoggle.log
```
