# Goviaty

Govee lights that follow your screen, using as little of your PC as possible.

<img src="assets/window.png" width="360" alt="The Goviaty window: a drawing of a monitor with a glowing light bar on each side, and the settings below it">

- **Easy setup.** Goviaty finds your lights. Then it lights up one section at a time, and you click where you see it.
- **Light on your PC.** The work runs on the graphics card or the processor, your choice, and can stay on the efficiency cores. The settings window is a separate process, so it uses nothing while it is closed.
- **Shares the lights.** When the screen is black, locked or off, Goviaty lets go of the lights, so Home Assistant or the Govee app can use them. It takes them back when there is a picture again.
- **Local.** It talks to the lights over your own network. No account, no cloud.

## What you need

- Windows 10 or 11
- A Govee light with **LAN Control** turned on in the Govee Home app (open the light, then its settings)

It was made for and tested with the Flow Plus light bars (H6056), which set themselves up. For other models, Goviaty asks how many sections they have. These are untested.

## Install

Download [goviaty.exe](https://github.com/Dynamitecrown/Goviaty/releases/latest/download/goviaty.exe), put it in a folder of its own and start it. Windows may warn that it does not know the program, because it is not signed: choose "More info", then "Run anyway".

It keeps its settings next to it, in `goviaty.json`. Allow it through the Windows firewall if asked, so that it can find your lights.

Goviaty lives in the tray. Click the icon to open the window, or right-click it to pause or quit.

### Build it yourself

With [Rust](https://rustup.rs) and the Visual Studio C++ build tools, run `cargo build --release`. The program is then in `target\release`.

## Home Assistant

Goviaty can tell Home Assistant when it is using the lights, so your automations know when to leave them alone. Add this to `configuration.yaml`, with a long random id of your own:

```yaml
template:
  - triggers:
      - trigger: webhook
        webhook_id: goviaty-CHANGE-ME
        allowed_methods: [POST]
        local_only: true
    binary_sensor:
      - name: Goviaty
        unique_id: goviaty
        state: "{{ trigger.json.active }}"
        auto_off: "00:02:30" # Goviaty repeats its report every minute
```

Then enter `http://<your Home Assistant>:8123/api/webhook/goviaty-CHANGE-ME` in Goviaty, under "When nothing is on screen". Automations can now check that `binary_sensor.goviaty` is off.

## How it works

| File | What it does |
| --- | --- |
| `main.rs` | Tray icon, and starting the window |
| `engine.rs` | The background work: screen to lights, and when to let go |
| `capture.rs` | Reads the screen's colors through DXGI Desktop Duplication |
| `lights.rs` | Govee's local network protocol, and the list of known models |
| `home_assistant.rs` | Reports to the webhook |
| `link.rs` | Messages between the window and the background process, on this PC only |
| `window.rs` | The window |
| `system.rs` | Efficiency cores, display power, start with Windows |

To add a model, add a line to `MODELS` in `lights.rs`. Run the tests with `cargo test`.

## Thanks

The idea, and what is known about Govee's streaming protocol, come from [govee-game-sync](https://github.com/HatiFlash/govee-game-sync). Goviaty is new code.

Not affiliated with Govee. MIT license.
