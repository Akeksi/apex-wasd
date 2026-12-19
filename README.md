# Apex WASD

Analog steering, throttle and brake from the W, A, S and D keys of a SteelSeries Apex Pro.

The Apex Pro measures how deep each key is pressed, but games only ever see on and off. This small Windows app reads the real key depth and passes it on as a virtual Xbox 360 controller. All other keys work as normal.

![The Apex WASD window](docs/screenshot.png)

| Key | Controller |
|---|---|
| A / D | Left stick, left and right (steering) |
| W | Right trigger (throttle) |
| S | Left trigger (brake) |

## Supported keyboards

| Keyboard | USB ID | Status |
|---|---|---|
| Apex Pro, full-size (2019) | `1038:1610` | Works, firmware 4.9.1 |
| Apex Pro TKL (2019) | `1038:1614` | Should work: [apex-analog-mapper](https://github.com/lavindeep/apex-analog-mapper) verified the same sensor request on it. Not tried with this app |

The app ignores other models. The 2023 and wireless versions are known not to answer the sensor request.

## Install

1. Install the [ViGEmBus driver](https://github.com/nefarius/ViGEmBus/releases/latest), which creates the virtual controller. It's no longer actively developed, but it works on Windows 11.
2. Download the zip from the [latest release](../../releases/latest) and unpack it somewhere you can write to. Settings are saved next to the exe.
3. Run `ApexWasd.exe` and press **Calibrate keys**. It takes about half a minute.

The exe isn't signed, so Windows SmartScreen may warn the first time you run it.

## Use

1. Start Apex WASD before the game.
2. Play. While analog is on, W/A/S/D are blocked as normal keys in every program.
3. Press **F8** to pause and again to resume, also in game. A low beep means paused, a high beep means on. While paused, the keys type normally and the controller stays connected but centred.
4. Close the window to quit.

You can change the pause key, beep and response curves in the window.

### Forza Horizon

- Turn Steam Input off for the game.
- In the advanced controller settings, set the inside deadzones for steering, acceleration and deceleration to 0.

### If something doesn't work

- **The game doesn't react:** start Apex WASD first, turn Steam Input off, and check that the game is set to use a controller.
- **The keys still act as normal keys, or the pause key does nothing:** the game probably runs as administrator. Run Apex WASD as administrator too.
- **It feels like an on/off switch:** calibrate again and hold each key all the way down. Then check that the bars in the window move gradually.

**Anti-cheat:** the app uses a keyboard hook and a virtual controller. Some online games may not allow that, so check the rules of the game you play.

## Settings only in config.json

- `sensor_exponent`: corrects for the sensor barely changing early in the press. Lower it if the start of the press feels dead.
- `deadzone` / `top_saturation`: share of the sensor range ignored at the top and bottom of the press.
- `block_digital_wasd`: `false` lets the normal key presses through as well.

## How it works

- `src/engine.rs` reads the sensors over USB about 165 times a second and updates the controller. The only thing it sends to the keyboard is the sensor read request (`0xD7`); it changes nothing on it.
- `src/hook.rs` blocks W/A/S/D and catches the pause key. If the sensors or the controller fail, the keys go back to normal.
- `src/config.rs` holds the settings and curves.
- `src/window.rs` and `src/raster.rs` show the window. It's drawn on the CPU, because loading a graphics driver would use more than ten times the memory.

The app makes no network connections and doesn't record what you type.

## Build

You need Rust (through rustup) and the Visual Studio C++ build tools.

    cargo test
    cargo build --release

Pushing a tag such as `v1.0.0` builds and publishes a release on GitHub.

## Credits

The sensor protocol was worked out by [apex-analog-mapper](https://github.com/lavindeep/apex-analog-mapper) (MIT), a larger app with per-game profiles and more bindings. The virtual controller is [ViGEmBus](https://github.com/nefarius/ViGEmBus) by Nefarius.

Licensed under [MIT](LICENSE). Not affiliated with or endorsed by SteelSeries or Microsoft.
