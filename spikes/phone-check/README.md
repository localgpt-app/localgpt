# The phone check (LocalGPT Camera, milestone 0)

The first code of LocalGPT's phone app, and the smallest thing that puts its
stack on a real iPhone before anything else is built: the egui window, the
motion sensor, pasting a link, the local network, and the encrypted channel's
handshake and pin. It takes the place of the contract's gate 0. Nothing of
the phone app itself is built until this passes.

Three programs, all Rust, in a crate of its own outside the workspace:

- **the check app** (`src/main.rs`, `src/ios.rs`, and the screens in
  `src/ui.rs`): one instruction at a time with its button, the live rate,
  tilt and roll, two sticks and a link field. It keeps the screen awake. It
  streams the contract's `motion.samples` at 100 a second over the channel,
  marks each step, and sends its facts once (iOS version and model, whether
  iOS asks before giving motion, the reference frames offered, the GPU's
  limit, the first frame's time, the connection attempts, the first error,
  the handshake's time).
- **`listener`** (`src/bin/listener.rs`, `src/listener.rs`), run on the Mac:
  port 9890, the link to copy and the computer's short key, `k` to swap its
  key for another and back, one line a second while samples arrive, a
  verdict for each step, and `phone-check-log.jsonl`.
- **`bundle`** (`src/bin/bundle.rs`): builds the app, puts it in
  `PhoneCheck.app`, signs it and starts it on the simulator or a phone.

The channel (`src/channel.rs`) is Noise `IK_25519_AESGCM_SHA256` through
`snow` 0.10.3, the design's own; the attitude conversion (`src/attitude.rs`)
and contract 3.3's decomposition (`src/decompose.rs`) are tested on the Mac
(`cargo test`).

## Before you start

Once per Mac:

- Xcode, signed into the team that holds the Apple Developer membership
  (Xcode, then Settings, then Accounts). The bundler reads only what Xcode
  keeps.
- The two Rust targets: `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.
- The team id: ten characters, on the Membership page of the Apple Developer
  account. It is passed with `--team` the first time.
- Today's LocalGPT built (`cargo xtask build app` at the top of the
  repository), for steps 14 and 15.
- If the Mac's firewall is on (System Settings, then Network, then
  Firewall), the first start of `listener` asks whether it may accept
  incoming connections: answer Allow. If that question never shows, or was
  answered Deny, add `listener` (in this folder's `target/debug/`) under
  Firewall, then Options, set to allow. Otherwise the phone connects and
  then hears nothing: the firewall takes the connection and never passes it
  on, and the phone shows "Interrupted handshake" on every attempt. Each
  rebuild of `listener` is a new program to the firewall and may ask again.

Once per phone:

- The cable, the phone unlocked, and "Trust This Computer" answered.
- Developer Mode on: Settings, then Privacy & Security, then Developer Mode.
  The phone restarts and asks for its passcode.
- For this run: Auto-Lock at 30 seconds (Settings, then Display &
  Brightness, then Auto-Lock), and the phone on the Mac's Wi-Fi.

**Time:** about 15 minutes of steps. Allow an hour the first time, for the
phone's restart, provisioning through Xcode, a first build from scratch, and
this bundler's first signed install, which has never run before.

## The run sheet

In a terminal on the Mac, in `spikes/phone-check`:

```bash
cargo run --bin listener
```

It prints a link and "This computer's key is ab12 cd34". If macOS asks
whether `listener` may accept incoming connections, allow it. Leave it
running. In a second terminal, in the same folder:

```bash
cargo run -- device --provision --team <your team id>   # the first time
cargo run -- device                                      # after that
```

The app, "Camera check", opens on the phone. Then:

| # | You | It passes when |
|---|---|---|
| 1 | On the Mac, copy the listener's link. On the phone, tap **Paste link** and allow the paste. Check that the key on the phone matches the listener's, then tap **Pair**. Allow local network access. | The phone pairs over the channel. The listener says "paired" and "step 1 passes", with the number of attempts, the first error and the handshake's time. |
| 2 | On the Mac, type `k` and Return in the listener. On the phone, tap **Done**. Wait for "isn't the one this phone paired with". Type `k` and Return again, then tap **Retry**. | With the other key, the listener could not read three first messages, closed each with "handshake failed", and received nothing more; the phone counted three and stopped. With its key back, Retry reconnects. |
| 3 | Tap the link field and type the listener's link with the on-screen keyboard, at least its first ten characters. Tap **Done**. | At least ten typed characters, matching the start of the link. |
| 4 | Hold the phone level in landscape, the camera away from you. Tap **Done**. | At least 50 samples a second (about 100 expected); tilt and roll within 5° of 0. |
| 5 | Turn it to the other landscape side, level. Tap **Done**. | Roll within 5° of 0, not ±180: the landscape sign. |
| 6 | Back as in step 4, tilt the camera up about 30°. Tap **Done**. | Tilt +20 to +40. |
| 7 | Back as in step 4, turn left about 90°. Tap **Done**. | Pan +75 to +105 from step 4. |
| 8 | Back as in step 4, tip the upper edge to the left about 20°. Tap **Done**. | Roll +10 to +30. |
| 9 | Lay it flat on a table, screen up, tap **Start**, and leave it alone for a minute: after 30 seconds the app switches reference frame by itself. | Recorded: the still drift of each frame, in degrees per minute. |
| 10 | Hold it in landscape aimed at a mark (a door frame) and tap **Aimed**. Turn round once, slowly, on the spot, until it aims at the mark again, and tap **Back**. The app switches frame; do it again. | Recorded: for each frame, the heading's error on return, in degrees per minute of the turn. |
| 11 | Push both sticks at once, in different directions, and tap **Done** while holding them (or just after). | Both sticks non-zero in the same samples. |
| 12 | Answer: did the screen stay on through step 9? | Yes (with Auto-Lock at 30 seconds it would otherwise have dimmed). |
| 13 | Go to the home screen, wait 5 seconds, and open the app again. | A new handshake and hello, then samples from 0 again. |
| 14 | On the Mac, open today's LocalGPT: **Phone**, then **Turn on** (or **Pair a device** if it is on), then click the address under the code. On the phone, tap **Paste link**. | The app records pairing, hello, welcome, ready and then a scene or timeline snapshot, and sends nothing else. |
| 15 | Swipe the app away in the app switcher, and open it again. | It reaches LocalGPT with the key read back from the Keychain, without pairing; then the listener over the channel with its own key read back, and hands over what it saw in steps 14 and 15. |

The phone shows each verdict as the listener sends it; the listener prints
them too.

Then, in LocalGPT's Phone panel, forget the check app's device. Stop the
listener with `q`. Read `phone-check-log.jsonl` (in `spikes/phone-check`)
before sending it back: it holds the Mac's local address and the phone's
model and iOS version, and never a key or a code.

On an iPad, the same steps; say also whether the app filled the screen.

If something stops you, the listener's lines and the app's own status line
say why. The usual suspects, in order: macOS's firewall prompt for
`listener` (step 1 never connects), the local network permission (Settings,
then Privacy & Security, then Local Network, then Camera check), and the
signing (the bundler's message names what is missing).

### What the bundler does

- `cargo run -- sim` builds for the simulator, signs the bundle ad hoc,
  installs it on the newest iPhone simulator and starts it; `--console` keeps
  its output in the terminal. The simulator has no motion sensor: the app
  says "This device has no motion sensor."; `--env PHONE_CHECK_SYNTHETIC=1`
  gives it made-up samples (level, panning slowly) to watch the listener
  work.
  The Keychain on the simulator wants an application identifier, which an
  ad hoc signature may not carry: `build.rs` links it into the executable,
  as Xcode does for a simulator build. With the Mac's firewall on, the
  simulator reaches the listener only at 127.0.0.1: `--env
  PHONE_CHECK_SIM_LOOPBACK=1` (simulator builds only) dials loopback at the
  link's port, and the link and its checks stay the LAN address's.
- `cargo run -- sim --no-launch --no-install` only assembles the bundle (and
  signs it ad hoc): no simulator.
- `cargo run -- device` finds the connected iPhone (or iPad), the team that
  holds the `app.localgpt` App ID from Xcode's profiles (or `--team`), a valid
  Apple Development certificate of that team and a development profile
  listing the phone. With `--provision`, which needs `--team`, Xcode makes
  the missing ones through a throwaway project, registering the phone with
  the team. It signs
  with the three development entitlements, installs with `devicectl` and
  starts the app.

Both mark the binary as built with the iOS 26 SDK: winit 0.30, eframe's,
has no scenes, and iOS 27 will not launch an app built with its own SDK
without them.

## Results

Not yet run on a phone. Fill in after the run, one row each (design 5.3):

| Result | What was seen | Decision |
|---|---|---|
| The app draws its first frame | | |
| Step 1, the paste | | |
| Step 3, typing | | |
| Step 1's handshake | | |
| Step 2, the pin | | |
| Step 1's attempts | | |
| Steps 4 to 8 | | |
| The rate | | |
| Steps 9 and 10 | | |
| Step 11 | | |
| Step 12 | | |
| Step 13 | | |
| Steps 14 and 15 | | |
| Motion authorization, and any prompt | | |
| The GPU's limit | | |
| On an iPad | | |
