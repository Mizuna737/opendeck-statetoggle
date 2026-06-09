# opendeck-statetoggle

A generic [OpenDeck](https://github.com/ninjadev64/OpenDeck) / OpenAction plugin that maps N shell-command-driven states onto a single button. State resolution, icons, short-press and long-press actions are all configured in the Property Inspector — no recompile needed.

## Features

- **N-state toggle** — define as many states as you need; the button cycles forward on short press
- **Custom icons** — per-state PNG paths (tilde-expanded), set at runtime via `set_image`
- **Three watch modes** — Subscribe (stream a process), Poll (interval), or None
- **Long press** — configurable threshold; short press runs `writeCommand`, long press runs `longPressCommand`
- **Shell env expansion** — commands run through `sh -c`, so `$ENV_VARS` work

## Requirements

- OpenDeck v2.x on Linux
- Rust toolchain (stable) — only needed if building from source

## Install

### Option A: prebuilt binary (recommended)

Download the latest release archive from the [Releases](../../releases) page, extract, and run `install.sh`:

```sh
tar xf statetoggle-*.tar.gz
cd statetoggle-*
./install.sh
```

### Option B: build from source

```sh
git clone https://github.com/maxhefley/opendeck-statetoggle
cd opendeck-statetoggle
cargo build --release
./install.sh
```

`install.sh` copies the binary and plugin bundle to `~/.config/opendeck/plugins/`.

Restart OpenDeck after installing.

## Settings reference

Configure each button via the Property Inspector. All fields are stored as JSON per-instance:

```jsonc
{
  "readCommand": "pactl get-source-mute @DEFAULT_SOURCE@",
  "watch": {
    "type": "Subscribe",
    "command": "pactl subscribe",
    "triggers": ["source"]
  },
  "longPressMs": 500,
  "states": [
    {
      "matchValue": "Mute: no",
      "writeCommand": "pactl set-source-mute @DEFAULT_SOURCE@ 1",
      "longPressCommand": "pactl set-source-mute @DEFAULT_SOURCE@ toggle",
      "iconPath": "~/.config/opendeck/icons/mic-on.png"
    },
    {
      "matchValue": "Mute: yes",
      "writeCommand": "pactl set-source-mute @DEFAULT_SOURCE@ 0",
      "longPressCommand": null,
      "iconPath": "~/.config/opendeck/icons/mic-off.png"
    }
  ]
}
```

### Top-level fields

| Field | Type | Description |
|-------|------|-------------|
| `readCommand` | string | Shell command whose stdout is checked against each state's `matchValue` (substring match). |
| `watch` | object | How to detect external state changes (see below). |
| `longPressMs` | number? | Duration in ms after which a held key triggers `longPressCommand` instead of `writeCommand`. Omit or set `0` to disable. |
| `states` | array | Ordered list of state definitions (minimum 2). |

### State fields

| Field | Type | Description |
|-------|------|-------------|
| `matchValue` | string | Substring that, when found in `readCommand` output, identifies this state. |
| `writeCommand` | string | Shell command run on **short press** while in this state. |
| `longPressCommand` | string? | Shell command run on **long press** while in this state. Omit or `null` to do nothing on long press. |
| `iconPath` | string? | `~`-expanded path to a PNG. Falls back to the manifest slot image if omitted. |

### Watch modes

| `type` | Extra fields | Behaviour |
|--------|-------------|-----------|
| `Subscribe` | `command`, `triggers[]` | Spawns `command`, re-reads state on any output line containing a trigger string. Restarts on exit. |
| `Poll` | `intervalMs` | Re-reads `readCommand` on a fixed interval (min 100 ms). |
| `None` | — | State only updates on key press. |

## Examples

The `examples/` directory contains ready-to-paste JSON settings for common use cases:

- **`audioSinkToggle.json`** — cycle between two PipeWire/PulseAudio output sinks
- **`micMute.json`** — toggle microphone mute with live icon updates

## Logging

```sh
tail -f /tmp/statetoggle.log
```

## License

MIT — see [LICENSE](LICENSE).
